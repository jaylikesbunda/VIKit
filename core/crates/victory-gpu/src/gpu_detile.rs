//! Detiling on the card: the console's tiled texture bytes, copied as they
//! are into a reusable upload ring ([`RingSpace`], 64 MiB), are turned into
//! linear rows by a compute program, straight into card memory, from where a
//! texture copy takes them. The CPU then copies runs of bytes once instead of
//! walking every element of every row.
//!
//! The addressing is [`victory_formats::texture::Layout::offset`]'s: per
//! block a base from the row and column of blocks, inside it the bytes the
//! three per-axis tables give ([`Layout::pattern_tables`]). So the modes
//! without pipe or bank XOR (`SW_*_S`, `SW_*_D`, thick 3D `S`/`D`): the same
//! that the CPU detiles. `_X` and `_T` modes are not addressable here either.
//!
//! Verified bit for bit against the CPU's [`Layout::detile`] on the card
//! (tests below).

use std::collections::VecDeque;

use victory_formats::texture::{Dimension, Error, Layout, Swizzle};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

/// The program: one thread per output dword of a row; `y` rows, `z` depth
/// slices (3D) of one subresource.
const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=16, b0), SRV(t0), SRV(t1), UAV(u0)"
cbuffer C : register(b0) {
    uint width, height, first, eb;
    uint bw, bh, bd, log2b;
    uint pitch_blocks, tail_x, tail_y, base;
    uint slice_size, row_pitch, depth_pitch, unused;
};
ByteAddressBuffer src : register(t0);
ByteAddressBuffer tables : register(t1);
RWByteAddressBuffer dst : register(u0);

uint address(uint x, uint y, uint inner, uint s) {
    uint xe = x + tail_x;
    uint ye = y + tail_y;
    uint row = (((ye / bh) * pitch_blocks) << log2b) + (tables.Load(4 * (bw + ye % bh)) | tables.Load(4 * (bw + bh + inner)));
    uint column = ((xe / bw) << log2b) + tables.Load(4 * (xe % bw));
    return s * slice_size + base + row + column;
}

[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint at = id.x * 4;
    if (at >= width * eb || id.y >= height) {
        return;
    }
    uint zi = first + id.z;
    uint s = zi / bd;
    uint inner = zi % bd;
    uint value = 0;
    if (eb >= 4) {
        uint x = at / eb;
        value = src.Load(address(x, id.y, inner, s) + at % eb);
    } else {
        for (uint j = 0; j < 4; j += eb) {
            uint x = (at + j) / eb;
            if (x < width) {
                uint a = address(x, id.y, inner, s);
                uint word = src.Load(a & ~3u);
                uint bits = (word >> ((a & 3u) * 8)) & (eb == 1 ? 0xffu : 0xffffu);
                value |= bits << (j * 8);
            }
        }
    }
    dst.Store(id.z * depth_pitch + id.y * row_pitch + at, value);
}
"#;

/// The root constants for one subresource, and the dispatch size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Job {
    pub constants: [u32; 16],
    pub groups: [u32; 3],
}

/// The per-axis tables of `layout`, as the program reads them: x, then y,
/// then z, as dwords. `None`: not addressable on the card.
pub(crate) fn tables(layout: &Layout) -> Option<Vec<u8>> {
    let [x, y, z] = layout.pattern_tables()?;
    let [bw, bh, bd] = layout.block;
    let depth = if layout.thick { bd as usize } else { 1 };
    if x.len() < bw as usize || y.len() < bh as usize || z.len() < depth {
        return None;
    }
    Some(x[..bw as usize].iter().chain(&y[..bh as usize]).chain(&z[..depth]).flat_map(|v| v.to_le_bytes()).collect())
}

/// What the program needs to detile mip `mip` of array slice `slice` (3D:
/// all its depth slices, `slice` 0) into rows `row_pitch` bytes apart, depth
/// slices `depth_pitch` apart. The same checks as the CPU's detile.
pub(crate) fn job(layout: &Layout, mip: u32, slice: u32, row_pitch: u32, depth_pitch: u32) -> Result<Job, Error> {
    let m = layout.mips.get(mip as usize).ok_or(Error::Invalid)?;
    if layout.desc.swizzle == Swizzle::LINEAR || layout.pattern_tables().is_none() || layout.desc.samples != 1 {
        return Err(Error::Unsupported);
    }
    if layout.size > u64::from(u32::MAX) {
        return Err(Error::Unsupported);
    }
    let three_d = layout.desc.dimension == Dimension::Tex3d;
    if three_d && slice != 0 {
        return Err(Error::Invalid);
    }
    let first = if three_d { 0 } else { slice };
    let eb = layout.desc.element_bytes;
    let bytes = m.width * eb;
    if row_pitch < bytes.next_multiple_of(4) || !row_pitch.is_multiple_of(4) || (m.depth > 1 && depth_pitch < row_pitch * m.height) {
        return Err(Error::TooSmall);
    }
    let [bw, bh, bd] = layout.block;
    let bd = if layout.thick { bd } else { 1 };
    let tail = m.tail.map_or((0, 0), |t| (t.x, t.y));
    let constants = [
        m.width,
        m.height,
        first,
        eb,
        bw,
        bh,
        bd,
        layout.alignment.trailing_zeros(),
        m.pitch / bw,
        tail.0,
        tail.1,
        m.offset as u32,
        layout.slice_size as u32,
        row_pitch,
        depth_pitch,
        0,
    ];
    let dwords = bytes.div_ceil(4);
    Ok(Job { constants, groups: [dwords.div_ceil(64), m.height, m.depth.max(1)] })
}

/// The compiled program and its root signature.
pub(crate) struct Detiler {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

impl Detiler {
    pub(crate) fn new(device: &ID3D12Device) -> windows::core::Result<Detiler> {
        let mut code: Option<ID3DBlob> = None;
        let mut diagnostics: Option<ID3DBlob> = None;
        // SAFETY: the source and names live through the call; then the
        // blob's own bytes, which hold the root signature too.
        unsafe {
            let compiled = D3DCompile(SOURCE.as_ptr().cast(), SOURCE.len(), s!("detile"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, Some(&mut diagnostics));
            if let (Err(_), Some(d)) = (&compiled, &diagnostics) {
                let text = std::slice::from_raw_parts(d.GetBufferPointer().cast::<u8>(), d.GetBufferSize());
                tracing::warn!("the card's detiler did not compile: {}", String::from_utf8_lossy(text));
                #[cfg(test)]
                eprintln!("{}", String::from_utf8_lossy(text));
            }
            compiled?;
            let code = code.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pso = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                ..Default::default()
            })?;
            Ok(Detiler { root, pso })
        }
    }

    /// Records `job`: tiled bytes at GPU address `tiled` (4-byte aligned,
    /// any heap the card reads), the layout's [`tables`] at `tables`, rows to
    /// `linear` (a buffer in the unordered-access state). Leaves the list's
    /// compute root signature and pipeline set to the detiler's.
    pub(crate) fn record(&self, list: &ID3D12GraphicsCommandList, job: &Job, tiled: u64, tables: u64, linear: u64) {
        // SAFETY: an open list; the addresses are the caller's, alive until
        // the list has run.
        unsafe {
            list.SetComputeRootSignature(&self.root);
            list.SetPipelineState(&self.pso);
            list.SetComputeRoot32BitConstants(0, 16, job.constants.as_ptr().cast(), 0);
            list.SetComputeRootShaderResourceView(1, tiled);
            list.SetComputeRootShaderResourceView(2, tables);
            list.SetComputeRootUnorderedAccessView(3, linear);
            list.Dispatch(job.groups[0], job.groups[1], job.groups[2]);
        }
    }
}

/// Space in a ring buffer of `size` bytes: pieces are taken at the head and
/// given back oldest first, each once the submission (`ticket`) that read it
/// has finished.
#[derive(Debug)]
pub(crate) struct RingSpace {
    size: u64,
    head: u64,
    /// (start, end, ticket), oldest first.
    live: VecDeque<(u64, u64, u64)>,
}

impl RingSpace {
    pub(crate) fn new(size: u64) -> Self {
        RingSpace { size, head: 0, live: VecDeque::new() }
    }

    /// Bytes held by pieces not given back.
    pub(crate) fn held(&self) -> u64 {
        self.live.iter().map(|&(s, e, _)| e - s).sum()
    }

    /// A piece of `len` bytes at a multiple of `align` (a power of two),
    /// read by submission `ticket`; `None`: no room until older ones finish.
    pub(crate) fn take(&mut self, len: u64, align: u64, ticket: u64) -> Option<u64> {
        if len == 0 || len > self.size {
            return None;
        }
        let up = |v: u64| v.next_multiple_of(align.max(1));
        let start = match (self.live.front(), self.live.back()) {
            (None, _) | (_, None) => {
                let at = up(self.head);
                if at + len <= self.size { at } else { 0 }
            }
            (Some(&(oldest, _, _)), Some(&(newest, _, _))) => {
                let wrapped = newest < oldest;
                let at = up(self.head);
                if !wrapped && at + len <= self.size {
                    at
                } else if !wrapped && len <= oldest {
                    0
                } else if wrapped && at + len <= oldest {
                    at
                } else {
                    return None;
                }
            }
        };
        self.live.push_back((start, start + len, ticket));
        self.head = start + len;
        Some(start)
    }

    /// Sets the submission that reads the piece taken at `start` (taken with
    /// a ticket of `u64::MAX`: not known yet). 0 gives it back at once.
    pub(crate) fn read_by(&mut self, start: u64, ticket: u64) {
        if let Some(piece) = self.live.iter_mut().find(|p| p.0 == start) {
            piece.2 = ticket;
        }
    }

    /// Gives back every piece read by submissions up to `finished`.
    pub(crate) fn finished(&mut self, finished: u64) {
        while self.live.front().is_some_and(|&(_, _, t)| t <= finished) {
            self.live.pop_front();
        }
        if self.live.is_empty() {
            self.head = 0;
        }
    }
}

/// `VIKIT_GPU_DETILE=1`: textures uploaded through a list's prelude are
/// detiled on the card (off by default).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VIKIT_GPU_DETILE").is_some_and(|v| v == "1"))
}

fn ring_mb(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(default).clamp(8, 1024) << 20
}

/// A ring buffer and its space.
pub(crate) struct Ring {
    pub buffer: ID3D12Resource,
    pub gpu: u64,
    /// The CPU mapping (upload ring only).
    pub data: *mut u8,
    pub space: std::sync::Mutex<RingSpace>,
}

/// The process's detiler, upload ring (tiled bytes and tables, written by
/// the CPU) and card ring (detiled rows, read by texture copies).
pub(crate) struct Engine {
    pub detiler: Detiler,
    pub upload: Ring,
    pub card: Ring,
}

// SAFETY: D3D12 objects are free-threaded; the upload mapping is written
// only inside pieces taken under the ring's lock, each by its owner alone.
unsafe impl Send for Engine {}
unsafe impl Sync for Engine {}

/// The engine, made at the first asking with the switch on.
pub(crate) fn engine() -> Option<&'static Engine> {
    static ENGINE: std::sync::OnceLock<Option<Engine>> = std::sync::OnceLock::new();
    ENGINE
        .get_or_init(|| {
            if !on() {
                return None;
            }
            let host = crate::host::host()?;
            let detiler = match Detiler::new(&host.device) {
                Ok(d) => d,
                Err(e) => {
                    tracing::warn!(error = %e, "VIKIT_GPU_DETILE: the card's detiler is not made; textures are detiled on the CPU");
                    return None;
                }
            };
            let (upload_bytes, card_bytes) = (ring_mb("VIKIT_GPU_DETILE_RING_MB", 64), ring_mb("VIKIT_GPU_DETILE_CARD_MB", 128));
            let (upload, data) = host.upload_buffer(upload_bytes)?;
            crate::host::name(&upload, || "VIKit detile ring (tiled bytes)".into());
            let card = crate::dxr::accel::buffer(&host.device, card_bytes, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
            crate::host::name(&card, || "VIKit detile ring (rows)".into());
            // SAFETY: live buffers.
            let (upload_gpu, card_gpu) = unsafe { (upload.GetGPUVirtualAddress(), card.GetGPUVirtualAddress()) };
            tracing::info!(upload_mb = upload_bytes >> 20, card_mb = card_bytes >> 20, "VIKIT_GPU_DETILE: textures are detiled on the card");
            Some(Engine {
                detiler,
                upload: Ring { buffer: upload, gpu: upload_gpu, data, space: std::sync::Mutex::new(RingSpace::new(upload_bytes)) },
                card: Ring { buffer: card, gpu: card_gpu, data: std::ptr::null_mut(), space: std::sync::Mutex::new(RingSpace::new(card_bytes)) },
            })
        })
        .as_ref()
}

/// The submission a list recorded now runs in, at the latest (as
/// `crate::host::retire` counts).
pub(crate) fn ticket() -> u64 {
    crate::host::submissions().0 + crate::queue::queued() + 4
}

fn finished_now(ring: &mut RingSpace) {
    ring.finished(crate::host::submissions().1);
}

/// Detiling a texture's subresources waits for the prelude: its tiled bytes
/// and tables stay in CPU memory until `record()` runs on the prelude (when
/// the real submission ticket is known), so an unrecorded or dropped `Pending`
/// can never wedge the GPU upload ring.
pub(crate) struct Pending {
    tiled: Vec<u8>,
    tables: Vec<u8>,
    /// (footprint index, job).
    pub jobs: Vec<(usize, Job)>,
}

impl Pending {
    /// Captures `tiled` and `layout`'s tables for `jobs`, which read only
    /// mips `first` and smaller: the first [`Layout::bytes_from`] bytes, all
    /// the program may address (it reads `src` as a root view, with no end:
    /// a shorter `tiled` would have it read the upload ring's next bytes).
    /// `None`: truncated input or layout not addressable on the card.
    ///
    /// (It asked for the whole `layout.size`: every texture held from a later
    /// level, `VICTORY_HELD_LEVELS`, went to the CPU, 74% of them, run 184217.)
    pub(crate) fn stage(layout: &Layout, first: u32, tiled: &[u8], jobs: Vec<(usize, Job)>) -> Option<Pending> {
        if (tiled.len() as u64) < layout.bytes_from(first) {
            return None;
        }
        let _ = engine()?;
        let table = tables(layout)?;
        Some(Pending { tiled: tiled.to_vec(), tables: table, jobs })
    }

    /// The tiled bytes as staged (for detiling on the CPU after all).
    pub(crate) fn tiled_bytes(&self) -> &[u8] {
        &self.tiled
    }

    /// Records the jobs on `list` (a prelude), copying tiled bytes + tables
    /// into the upload ring and detiling rows into the card ring with the real
    /// submission `ticket()`; `footprint_offset(i)` gives footprint `i`'s
    /// offset. `None`: no room in either ring (caller falls back to CPU).
    pub(crate) fn record(&self, list: &ID3D12GraphicsCommandList, bytes: u64, footprint_offset: impl Fn(usize) -> u64) -> Option<u64> {
        let e = engine()?;
        let ticket = ticket();
        let tiled_padded = (self.tiled.len() as u64).next_multiple_of(256);
        let upload_len = tiled_padded + self.tables.len() as u64;
        let upload_at = {
            let mut s = e.upload.space.lock().unwrap_or_else(|e| e.into_inner());
            finished_now(&mut s);
            s.take(upload_len, 256, ticket)?
        };
        let rows_at = {
            let mut s = e.card.space.lock().unwrap_or_else(|e| e.into_inner());
            finished_now(&mut s);
            s.take(bytes, 512, ticket)
        };
        let Some(rows_at) = rows_at else {
            let mut s = e.upload.space.lock().unwrap_or_else(|e| e.into_inner());
            s.read_by(upload_at, 0);
            finished_now(&mut s);
            return None;
        };
        let tables_at = upload_at + tiled_padded;
        // SAFETY: `[upload_at, upload_at + upload_len)` of the mapping is ours until `ticket` finishes.
        unsafe {
            std::ptr::copy_nonoverlapping(self.tiled.as_ptr(), e.upload.data.add(upload_at as usize), self.tiled.len());
            std::ptr::copy_nonoverlapping(self.tables.as_ptr(), e.upload.data.add(tables_at as usize), self.tables.len());
        }
        for (i, job) in &self.jobs {
            e.detiler.record(list, job, e.upload.gpu + upload_at, e.upload.gpu + tables_at, e.card.gpu + rows_at + footprint_offset(*i));
        }
        Some(rows_at)
    }
}

/// After the prelude's detiling: the card ring to a copy source.
pub(crate) fn rows_readable(list: &ID3D12GraphicsCommandList) {
    let Some(e) = engine() else { return };
    let barrier = crate::host::transition(&e.card.buffer, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    // SAFETY: an open list and a live buffer.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

/// After the prelude's texture copies: return the card ring to unordered access
/// so another prelude in the same `ExecuteCommandLists` submission can detile
/// into it without a resource-state mismatch.
pub(crate) fn rows_done(list: &ID3D12GraphicsCommandList) {
    let Some(e) = engine() else { return };
    let barrier = crate::host::transition(&e.card.buffer, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    // SAFETY: an open list and a live buffer.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_formats::texture::Desc;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::core::Interface;

    #[test]
    fn the_ring_reuses_space_once_readers_finish() {
        let mut r = RingSpace::new(1000);
        assert_eq!(r.take(400, 1, 1), Some(0));
        assert_eq!(r.take(400, 256, 2), Some(512));
        // No room before ticket 1 finishes.
        assert_eq!(r.take(300, 1, 3), None);
        r.finished(1);
        // Wraps to the start, in front of the piece still read.
        assert_eq!(r.take(300, 1, 3), Some(0));
        assert_eq!(r.take(250, 1, 4), None);
        assert_eq!(r.take(100, 1, 4), Some(300));
        assert_eq!(r.held(), 800);
        r.finished(2);
        assert_eq!(r.take(512, 1, 5), Some(400));
        assert_eq!(r.take(100, 1, 6), None);
        r.finished(6);
        assert_eq!((r.held(), r.take(1000, 1, 7)), (0, Some(0)));
        assert_eq!(r.take(1, 1, 7), None);
        assert_eq!(r.take(1001, 1, 8), None);
    }

    fn desc(width: u32, height: u32, depth: u32, mips: u32, element_bytes: u32, swizzle: Swizzle, dimension: Dimension) -> Desc {
        Desc { dimension, width, height, depth, mips, element_bytes, block: 1, samples: 1, swizzle }
    }

    fn buffer(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, len: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: len.max(256),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    }

    fn write(r: &ID3D12Resource, at: usize, bytes: &[u8]) {
        let mut p = std::ptr::null_mut();
        // SAFETY: a mapped upload buffer at least `at + len` long.
        unsafe {
            r.Map(0, None, Some(&mut p)).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast::<u8>().add(at), bytes.len());
            r.Unmap(0, None);
        }
    }

    /// Every element size, both kinds of thin block at 4 KiB and 64 KiB, mip
    /// tails, array slices and a thick 3D texture: the card's rows equal
    /// the CPU's byte for byte.
    #[test]
    fn the_cards_detile_equals_the_cpus() {
        let mut device: Option<ID3D12Device> = None;
        // SAFETY: the default adapter.
        if unsafe { windows::Win32::Graphics::Direct3D12::D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device) }.is_err() {
            eprintln!("detile test: no D3D12 device");
            return;
        }
        let device = device.unwrap();
        let detiler = Detiler::new(&device).expect("the detiler compiles");
        let cases = [
            desc(64, 64, 1, 7, 4, Swizzle::SW_64KB_D, Dimension::Tex2d),
            desc(100, 60, 1, 7, 1, Swizzle::SW_64KB_D, Dimension::Tex2d),
            desc(250, 175, 1, 8, 8, Swizzle::SW_4KB_S, Dimension::Tex2d),
            desc(33, 17, 1, 6, 1, Swizzle::SW_4KB_D, Dimension::Tex2d),
            desc(40, 9, 3, 3, 2, Swizzle::SW_64KB_S, Dimension::Tex2d),
            desc(70, 70, 2, 4, 16, Swizzle::SW_4KB_S, Dimension::Tex2d),
            desc(300, 200, 1, 9, 2, Swizzle::SW_64KB_S, Dimension::Tex2d),
            desc(37, 21, 9, 3, 4, Swizzle::SW_64KB_S, Dimension::Tex3d),
            desc(16, 16, 16, 2, 8, Swizzle::SW_4KB_S, Dimension::Tex3d),
        ];
        // SAFETY: plain creation of a queue, allocator, list and fence.
        let (queue, allocator, fence): (ID3D12CommandQueue, ID3D12CommandAllocator, ID3D12Fence) = unsafe {
            (
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap(),
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap(),
                device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap(),
            )
        };
        let mut checked = 0;
        for (n, d) in cases.iter().enumerate() {
            let layout = Layout::new(d).unwrap();
            assert!(layout.addressable(), "{d:?}");
            let tiled: Vec<u8> = (0..layout.size).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8 ^ (n as u8)).collect();
            let table = tables(&layout).unwrap();
            let slices = if d.dimension == Dimension::Tex3d { 1 } else { d.depth };
            for mip in 0..d.mips {
                for slice in 0..slices {
                    let m = layout.mips[mip as usize];
                    let row_pitch = (m.width * d.element_bytes).next_multiple_of(256);
                    let depth_pitch = row_pitch * m.height;
                    let out_len = u64::from(depth_pitch) * u64::from(m.depth.max(1));
                    let mut want = vec![0u8; out_len as usize];
                    layout.detile(&tiled, mip, slice, &mut want, row_pitch as usize, depth_pitch as usize).unwrap();
                    let job = job(&layout, mip, slice, row_pitch, depth_pitch).unwrap();

                    let src = buffer(&device, D3D12_HEAP_TYPE_UPLOAD, layout.size + table.len() as u64 + 256, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
                    let table_at = layout.size.next_multiple_of(256);
                    write(&src, 0, &tiled);
                    write(&src, table_at as usize, &table);
                    let out = buffer(&device, D3D12_HEAP_TYPE_DEFAULT, out_len, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
                    let back = buffer(&device, D3D12_HEAP_TYPE_READBACK, out_len, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
                    // SAFETY: an open list over live buffers; waited on below.
                    unsafe {
                        allocator.Reset().unwrap();
                        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
                        let base = src.GetGPUVirtualAddress();
                        // (The output starts in the common state: promoted to
                        // unordered access by the dispatch, to a copy source after.)
                        detiler.record(&list, &job, base, base + table_at, out.GetGPUVirtualAddress());
                        let barrier = D3D12_RESOURCE_BARRIER {
                            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                    pResource: std::mem::transmute_copy(&out),
                                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                    StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                    StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                                }),
                            },
                        };
                        list.ResourceBarrier(&[barrier]);
                        list.CopyBufferRegion(&back, 0, &out, 0, out_len);
                        list.Close().unwrap();
                        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
                        checked += 1;
                        queue.Signal(&fence, checked).unwrap();
                        let event = windows::Win32::System::Threading::CreateEventW(None, false, false, None).unwrap();
                        fence.SetEventOnCompletion(checked, event).unwrap();
                        windows::Win32::System::Threading::WaitForSingleObject(event, 10_000);
                        assert!(device.GetDeviceRemovedReason().is_ok(), "device removed");
                        let mut p = std::ptr::null_mut();
                        back.Map(0, None, Some(&mut p)).unwrap();
                        let got = std::slice::from_raw_parts(p.cast::<u8>(), out_len as usize);
                        // Compare the rows' bytes (past a row's width is padding).
                        let row_bytes = (m.width * d.element_bytes) as usize;
                        for z in 0..m.depth.max(1) as usize {
                            for y in 0..m.height as usize {
                                let at = z * depth_pitch as usize + y * row_pitch as usize;
                                assert_eq!(&got[at..at + row_bytes], &want[at..at + row_bytes], "case {n} {d:?} mip {mip} slice {slice} z {z} row {y}");
                            }
                        }
                        back.Unmap(0, None);
                    }
                }
            }
        }
        eprintln!("detile test: {checked} subresources equal");
        assert!(checked > 40);
    }

    #[test]
    fn ring_space_rollback_with_read_by_zero_never_wedges() {
        let mut r = RingSpace::new(1024);
        let a = r.take(512, 256, 10).unwrap();
        let b = r.take(512, 256, 10).unwrap();
        assert_eq!(r.take(256, 256, 10), None);
        // Roll back `a` immediately (e.g., card ring full): finished(0) frees `a`.
        r.read_by(a, 0);
        r.finished(0);
        assert_eq!(r.held(), 512);
        assert_eq!(r.take(512, 256, 11), Some(0));
        r.read_by(b, 0);
        r.finished(11);
        assert_eq!(r.held(), 0);
    }
}
