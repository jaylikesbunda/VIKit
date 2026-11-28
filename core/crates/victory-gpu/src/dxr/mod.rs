//! Native DXR 1.1 structures beside the console's (`VICTORY_RT_DXR=1`, off by
//! default; needs ray-tracing tier 1.1).
//!
//! Every bottom- and top-level build the title asks its structure builder
//! for is built a second time by the host's driver, on the same host list
//! right after the builder's own dispatches: bottom levels from the title's
//! vertex and index buffers (their host copies), top levels from the
//! title's instance descriptions with each console bottom level's address
//! replaced by its native one. The console structures stay as they are
//! (the title reads their sizes, and the translated trace programs walk
//! them) until programs are switched to inline ray queries on the native
//! ones; this module only makes and keeps the native structures, by the
//! title address of the console structure each stands for ([`scene`]).
//!
//! shortcut: a top level's instance descriptions are read from title memory
//! on the CPU when the build is recorded; instances a shader writes on the
//! card would be read stale (counted as `instances_unknown` when their
//! bottom level is not one we know).

pub(crate) mod accel;
pub(crate) mod geometry;
pub(crate) mod scene;
#[cfg(test)]
mod tests;

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

/// One build of a batch, as the title's builder was given it.
#[derive(Debug, Clone, Copy)]
pub struct DxrBuild {
    /// Title address of the console structure.
    pub dest: u64,
    /// Title address of the source structure for `PERFORM_UPDATE` (`0x20`), or 0.
    pub source: u64,
    /// Title bytes it takes (the builder's own size), 0 if unknown.
    pub extent: u64,
    /// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE`: 0 top, 1 bottom.
    pub kind: u32,
    pub flags: u32,
    pub count: u32,
    /// `D3D12_ELEMENTS_LAYOUT`: 0 array, 1 array of pointers.
    pub layout: u32,
    /// Title address of the descriptions (bottom) or instances (top).
    pub descs: u64,
}

/// Whether native structures were asked for.
pub fn requested() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RT_DXR").is_some_and(|v| v == "1" || v == "compare"))
}

/// The host device's, once: asked for and the card can.
fn on() -> Option<&'static ID3D12Device5> {
    static DEVICE: OnceLock<Option<ID3D12Device5>> = OnceLock::new();
    DEVICE
        .get_or_init(|| {
            if !requested() {
                return None;
            }
            let host = crate::host::host()?;
            if !accel::supported(&host.device) {
                tracing::warn!("ray tracing (VICTORY_RT_DXR): the card has no ray-tracing tier 1.1; native structures stay off");
                return None;
            }
            let device = host.device.cast::<ID3D12Device5>().ok();
            if device.is_some() {
                tracing::info!(
                    budget_mb = budget() >> 20,
                    passive = passive(),
                    stage = STAGE_NAMES[usize::from(stage())],
                    "ray tracing (VICTORY_RT_DXR): tier 1.1 present, native structures on"
                );
            }
            device
        })
        .as_ref()
}

fn budget() -> u64 {
    static MB: OnceLock<u64> = OnceLock::new();
    *MB.get_or_init(|| std::env::var("VICTORY_RT_DXR_MB").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(2048)) << 20
}

/// What keeps a native structure alive, plus whether the command list that
/// builds it has reached submission (so parallel thin-list workers translating
/// another list never bind a BLAS whose build has not been submitted yet) and
/// whether it was built with `ALLOW_UPDATE` (`0x01`) for in-place refit.
struct Kept {
    resource: ID3D12Resource,
    ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    allow_update: bool,
}
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Kept {}

/// How much of the native path runs (`VICTORY_RT_DXR_STAGE`), to bisect the
/// card hangs every native run has had: `read` only snapshots the build
/// descriptions on the title's thread (nothing is recorded); `barrier` also
/// puts our work into the title's list but records only its barriers (no
/// builds, no state set again); `replay` records the barriers and has the
/// title's state set again after them, as a batch with builds does, but
/// builds nothing; `bottom` builds bottom levels only (as
/// `VICTORY_RT_DXR_TOP=0`); anything else, all of it. (Run 2026-11-28
/// `barrier`: no hang.)
const STAGE_READ: u8 = 0;
const STAGE_BARRIER: u8 = 1;
const STAGE_REPLAY: u8 = 2;
const STAGE_BOTTOM: u8 = 3;
const STAGE_ALL: u8 = 4;
const STAGE_NAMES: [&str; 5] = ["read", "barrier", "replay", "bottom", "all"];

fn stage() -> u8 {
    static STAGE: OnceLock<u8> = OnceLock::new();
    *STAGE.get_or_init(|| match std::env::var("VICTORY_RT_DXR_STAGE").as_deref().map(str::trim) {
        Ok("read") => STAGE_READ,
        Ok("barrier") => STAGE_BARRIER,
        Ok("replay") => STAGE_REPLAY,
        Ok("bottom") => STAGE_BOTTOM,
        _ => STAGE_ALL,
    })
}

fn top_enabled() -> bool {
    if stage() < STAGE_ALL {
        return false;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RT_DXR_TOP").is_none_or(|v| v != "0"))
}

/// Per-frame cap on fresh native DXR BLAS builds (`VICTORY_RT_DXR_MAX_PER_FRAME`,
/// default `32`, `0` = unlimited) so a 400+ BLAS startup burst in one command
/// list cannot exceed Windows' 2-second TDR (`DXGI_ERROR_DEVICE_HUNG`).
fn max_builds_per_frame() -> u32 {
    static MAX: OnceLock<u32> = OnceLock::new();
    *MAX.get_or_init(|| {
        std::env::var("VICTORY_RT_DXR_MAX_PER_FRAME")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(32)
    })
}

/// Per-frame triangle cap for fresh native DXR BLAS builds (`250_000` by default
/// when `max_builds_per_frame() > 0`).
const MAX_TRIS_PER_FRAME: u64 = 250_000;

/// `(frame, built_count, built_triangles)` for per-frame TDR pacing.
static FRAME_BUDGET: Mutex<(u64, u32, u64)> = Mutex::new((u64::MAX, 0, 0));

fn take_frame_build_slot(triangles: u64) -> bool {
    let cap = max_builds_per_frame();
    if cap == 0 {
        return true;
    }
    let frame = crate::frame::current();
    let mut b = FRAME_BUDGET.lock().unwrap_or_else(|e| e.into_inner());
    if b.0 != frame {
        *b = (frame, 0, 0);
    }
    if b.1 >= cap || (b.1 > 0 && b.2.saturating_add(triangles) > MAX_TRIS_PER_FRAME) {
        return false;
    }
    b.1 += 1;
    b.2 = b.2.saturating_add(triangles);
    true
}

static SCENE: Mutex<scene::Scene<Kept>> = Mutex::new(scene::Scene::new(u64::MAX));

/// Counters for the line every 10 s: bottom builds, top builds, triangles,
/// instances, instances whose bottom level is unknown, refused builds,
/// builds over the budget, in-place `PERFORM_UPDATE` BLAS refits, and
/// per-frame TDR-paced deferrals.
static COUNTS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
const BOTTOM: usize = 0;
const TOP: usize = 1;
const TRIANGLES: usize = 2;
const INSTANCES: usize = 3;
const UNKNOWN: usize = 4;
const REFUSED: usize = 5;
const OVER: usize = 6;
const UPDATED: usize = 7;
const PACED: usize = 8;

/// The native structure standing for the console one at `at`: its host GPU
/// address.
pub(crate) fn native(at: u64) -> Option<u64> {
    SCENE.lock().unwrap_or_else(|e| e.into_inner()).get(at).map(|e| e.gpu)
}

enum BatchRecords {
    Bottom(Result<Vec<Vec<u8>>, &'static str>),
    Top(Result<Vec<u8>, &'static str>),
    Other,
}

/// Builds `builds` natively on the host list behind the title's `list`,
/// after the title's builder recorded its own.
pub fn dxr_build_batched(list: *mut c_void, builds: &[DxrBuild]) {
    if on().is_none() {
        return;
    }
    // Snapshot both geometry descriptions (bottom) and instance descriptions
    // (top) synchronously at the title's call before returning, as the title
    // may reuse that memory before thin-list translation runs.
    let read: Vec<(DxrBuild, BatchRecords)> = builds
        .iter()
        .map(|b| {
            let rec = match b.kind {
                1 => BatchRecords::Bottom(bottom_records(b)),
                0 => BatchRecords::Top(top_records(b)),
                _ => BatchRecords::Other,
            };
            (*b, rec)
        })
        .collect();
    if stage() == STAGE_READ {
        // (The snapshots above are all this stage does.)
        COUNTS[REFUSED].fetch_add(read.len() as u64, Relaxed);
        report();
        return;
    }
    let work: crate::list::External = Box::new(move |host_list| {
        let Some(device) = on() else { return false };
        let Ok(list4) = host_list.list.cast::<ID3D12GraphicsCommandList4>() else { return false };
        // Ensure any preceding skinning / compute UAV writes on this list have
        // completed before native builds read vertex/index buffers.
        // SAFETY: an open command list; null UAV barrier synchronizes all UAVs.
        unsafe {
            list4.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                ..Default::default()
            }]);
        }
        if stage() <= STAGE_REPLAY {
            // The two barriers a batch with builds has, and nothing else:
            // nothing is built; with `replay` the title's state is set again
            // after them, as after a batch that built.
            // SAFETY: as above.
            unsafe {
                list4.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    ..Default::default()
                }]);
            }
            COUNTS[REFUSED].fetch_add(read.len() as u64, Relaxed);
            report();
            return stage() == STAGE_REPLAY;
        }
        // Bottom levels first: a batch's top level names those built with it.
        let mut same_batch: Vec<u64> = Vec::new();
        let mut refreshed: std::collections::HashSet<(u64, u64, u64)> = std::collections::HashSet::new();
        let mut recorded_bottom = false;
        let mut recorded_top = false;
        for (b, records) in &read {
            if let BatchRecords::Bottom(records) = records {
                match records {
                    Ok(records) => {
                        if bottom(device, host_list, &list4, b, records, &same_batch, &mut refreshed) {
                            same_batch.push(b.dest);
                            recorded_bottom = true;
                        }
                    }
                    Err(why) => refuse(why, b.dest),
                }
            }
        }
        // One UAV barrier for all disjoint BLAS builds in this batch (instead
        // of serializing every BLAS one by one on the GPU).
        if recorded_bottom {
            // SAFETY: open command list; null UAV barrier covers all BLAS builds above.
            unsafe {
                list4.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    ..Default::default()
                }]);
            }
        }
        if top_enabled() {
            for (b, records) in &read {
                if let BatchRecords::Top(records) = records {
                    match records {
                        Ok(console) => {
                            if top(device, host_list, &list4, b, console, &same_batch) {
                                recorded_top = true;
                            }
                        }
                        Err(why) => refuse(why, b.dest),
                    }
                }
            }
        }
        if recorded_top {
            // SAFETY: open command list; make TLAS builds visible to subsequent work.
            unsafe {
                list4.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                    ..Default::default()
                }]);
            }
        }
        report();
        // `BuildRaytracingAccelerationStructure` invalidates the command
        // list's compute root signature, PSO, and descriptor heaps on D3D12
        // (spec & NVIDIA driver); returning `true` makes `list::run_external`
        // call `state.replay(host)` before the next draw/dispatch.
        recorded_bottom || recorded_top
    });
    if !crate::list::external(list as crate::object::This, work) {
        refuse("the title's list records nowhere", builds.first().map_or(0, |b| b.dest));
    }
}

/// A top level's instance descriptions, 64 bytes each, snapshotted synchronously.
fn top_records(b: &DxrBuild) -> Result<Vec<u8>, &'static str> {
    if b.layout != 0 {
        return Err("top level from an array of pointers");
    }
    if b.count == 0 || b.count > (1 << 20) {
        return Err("instance count");
    }
    title_bytes(b.descs, b.count as usize * accel::INSTANCE_BYTES).ok_or("instances unreadable")
}

/// A bottom level's geometry descriptions, 56 bytes each, read from title
/// memory (an array, or an array of pointers to them).
fn bottom_records(b: &DxrBuild) -> Result<Vec<Vec<u8>>, &'static str> {
    if b.count == 0 || b.count > 4096 {
        return Err("geometry count");
    }
    if b.layout == 0 {
        let all = title_bytes(b.descs, b.count as usize * geometry::GEOMETRY_DESC_BYTES).ok_or("descriptions unreadable")?;
        return Ok(all.chunks_exact(geometry::GEOMETRY_DESC_BYTES).map(<[u8]>::to_vec).collect());
    }
    let pointers = title_bytes(b.descs, b.count as usize * 8).ok_or("pointers unreadable")?;
    pointers
        .chunks_exact(8)
        .map(|p| title_bytes(u64::from_le_bytes(p.try_into().unwrap_or_default()), geometry::GEOMETRY_DESC_BYTES).ok_or("a description unreadable"))
        .collect()
}

/// The console structure at `dest` is gone or copied over: its native one goes.
pub fn dxr_forget(dest: u64, len: u64) {
    if on().is_none() {
        return;
    }
    let gone = SCENE.lock().unwrap_or_else(|e| e.into_inner()).forget(dest, len);
    for e in gone {
        crate::host::retire(e.keep);
    }
}

/// A copy (or compaction) of the console structure at `source` to `dest`:
/// the native one is shared, under the new address too.
pub fn dxr_copied(dest: u64, source: u64, extent: u64) {
    if on().is_none() {
        return;
    }
    let mut s = SCENE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = s.get(source) else { return };
    let (gpu, bottom, keep) = (
        e.gpu,
        e.bottom,
        Kept { resource: e.keep.resource.clone(), ready: e.keep.ready.clone(), allow_update: e.keep.allow_update },
    );
    let gone = s.insert(dest, scene::Entry { extent, gpu, bytes: 0, bottom, frame: crate::frame::current(), keep });
    drop(s);
    for e in gone {
        crate::host::retire(e.keep);
    }
}

/// Reads `len` bytes of title memory at `at` (null-safe; the builder's own
/// DLL reads the same descriptions on the CPU).
fn title_bytes(at: u64, len: usize) -> Option<Vec<u8>> {
    if at == 0 || len == 0 {
        return None;
    }
    let mut out = vec![0u8; len];
    let read = if crate::safecopy::on() {
        // SAFETY: our own buffer as destination; a fault in title memory
        // leaves through the copy's failing exit.
        unsafe { crate::safecopy::copy(out.as_mut_ptr(), at as *const u8, len) }
    } else {
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut done = 0usize;
        // SAFETY: reading our own process into our own buffer; unmapped
        // title memory fails the call instead of faulting.
        (unsafe { ReadProcessMemory(GetCurrentProcess(), at as *const c_void, out.as_mut_ptr().cast(), len, &mut done) } != 0) && done == len
    };
    read.then_some(out)
}

/// Whether native builds only read host copies that exist already, making
/// none and bringing none up to date (`VICTORY_RT_DXR_PASSIVE`, on unless
/// `0`). They run on the list right after the console builder's own
/// dispatches, which brought their inputs up to date on this list already;
/// a refresh of ours can only put title memory (stale where the card wrote:
/// skinning, the builder's own stores, copies that stay on the card) over
/// what the builder's next dispatches read. Every run that refreshed here
/// hung the card inside the console builder's kernels (TDR), and none
/// without native builds did.
fn passive() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RT_DXR_PASSIVE").is_none_or(|v| v != "0"))
}

/// The host GPU address of title memory `[at, at + len)`. Passive (the
/// default): the title buffer's copy as it is, kept alive for `list`, or
/// `None` if no copy holds it. Otherwise brought up to date on `list` when it
/// is submitted (deduplicating page-aligned refreshes within a batch so
/// shared vertex/index pools are not refreshed hundreds of times).
fn host_address(
    list: &crate::host::HostList,
    at: u64,
    len: u64,
    refreshed: &mut std::collections::HashSet<(u64, u64, u64)>,
) -> Option<u64> {
    if passive() {
        let shadow = crate::shadow::peek(at, len)?;
        list.keep_in_place(&shadow);
        return Some(shadow.gpu(at));
    }
    let shadow = crate::shadow::find_any(at, len)?;
    let key = (shadow.id(), at & !4095, at.saturating_add(len).next_multiple_of(4096));
    if refreshed.insert(key) {
        shadow.refresh(list, at, len);
    }
    Some(shadow.gpu(at))
}

fn refuse(why: &str, dest: u64) {
    let n = COUNTS[REFUSED].fetch_add(1, Relaxed) + 1;
    if n <= 16 || n.is_power_of_two() {
        tracing::info!(times = n, dest = format_args!("{dest:#x}"), why, "ray tracing (VICTORY_RT_DXR): a build stays console-only");
    }
}

fn bottom(
    device: &ID3D12Device5,
    list: &crate::host::HostList,
    list4: &ID3D12GraphicsCommandList4,
    b: &DxrBuild,
    records: &[Vec<u8>],
    same_batch: &[u64],
    refreshed: &mut std::collections::HashSet<(u64, u64, u64)>,
) -> bool {
    let mut parsed = Vec::with_capacity(records.len());
    let mut triangles = 0u64;
    for r in records {
        let t = match geometry::parse(r) {
            Ok(t) => t,
            Err(why) => {
                refuse(why.reason(), b.dest);
                return false;
            }
        };
        triangles += u64::from(t.triangles());
        parsed.push(t);
    }
    // Pace fresh bottom-level builds per frame so a 400+ BLAS startup burst
    // cannot push one command list past Windows' 2-second TDR. In-place
    // `PERFORM_UPDATE` (`0x20`) refits bypass the fresh-build cap.
    let is_update = (b.flags & 0x20) != 0 && b.source != 0 && b.source == b.dest;
    if !is_update && !take_frame_build_slot(triangles) {
        COUNTS[PACED].fetch_add(1, Relaxed);
        return false;
    }
    let mut descs = Vec::with_capacity(parsed.len());
    for t in parsed {
        let Some(vertices) = host_address(list, t.vertex_buffer, t.vertex_bytes(), refreshed) else {
            refuse("vertices in no title buffer", b.dest);
            return false;
        };
        let indices = if t.index_format == 0 {
            0
        } else {
            match host_address(list, t.index_buffer, t.index_bytes(), refreshed) {
                Some(at) => at,
                None => {
                    refuse("indices in no title buffer", b.dest);
                    return false;
                }
            }
        };
        let transform = if t.transform == 0 {
            0
        } else {
            match host_address(list, t.transform, 48, refreshed) {
                Some(at) => at,
                None => {
                    refuse("transform in no title buffer", b.dest);
                    return false;
                }
            }
        };
        // Verify host GPU virtual address alignment too (`Shadow::start` may be
        // less aligned than the title buffer offset).
        let align = geometry::vertex_align(t.vertex_format);
        let idx_align = match t.index_format {
            57 => 2,
            42 => 4,
            _ => 0,
        };
        if !vertices.is_multiple_of(align)
            || (idx_align != 0 && !indices.is_multiple_of(idx_align))
            || (transform != 0 && !transform.is_multiple_of(16))
        {
            refuse("host GPU address misaligned for DXR", b.dest);
            return false;
        }
        descs.push(accel::triangles(t.flags, transform, t.index_format, t.index_count, indices, t.vertex_format, t.vertex_count, vertices, t.vertex_stride));
    }
    let flags = host_build_flags(b.flags);
    let inputs = accel::bottom_inputs(&descs, flags);
    if record(device, list, list4, b, &inputs, true, same_batch) {
        COUNTS[TRIANGLES].fetch_add(triangles, Relaxed);
        true
    } else {
        false
    }
}

/// Normalizes console build flags to valid PC DXR 1.1 build flags (never sets
/// both `PREFER_FAST_TRACE` and `PREFER_FAST_BUILD`, which D3D12 rejects).
/// Strips `PERFORM_UPDATE` (`0x20`) here; [`record`] re-applies it only when
/// an eligible `ALLOW_UPDATE` (`0x01`) source BLAS is live in `SCENE`.
fn host_build_flags(raw: u32) -> D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS {
    let mut bits = raw & 0x0d;
    if bits & 0x0c == 0x0c {
        bits &= !0x04;
    }
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(bits as i32)
}

fn top(
    device: &ID3D12Device5,
    list: &crate::host::HostList,
    list4: &ID3D12GraphicsCommandList4,
    b: &DxrBuild,
    console: &[u8],
    same_batch: &[u64],
) -> bool {
    let Some(host) = crate::host::host() else { return false };
    let Some((upload, data)) = host.upload_buffer((console.len() as u64).next_multiple_of(256)) else {
        refuse("no upload memory", b.dest);
        return false;
    };
    let mut unknown = 0u64;
    let mut unready = 0u64;
    {
        let s = SCENE.lock().unwrap_or_else(|e| e.into_inner());
        for (i, d) in console.chunks_exact(accel::INSTANCE_BYTES).enumerate() {
            // An instance whose bottom level has no native one (or whose
            // building command list on another thin-list worker has not yet
            // been submitted) names none (a null structure: rays miss it).
            let console_blas = accel::instance_blas(d);
            let blas = match s.get(console_blas) {
                Some(e) if e.bottom && (same_batch.contains(&console_blas) || e.keep.ready.load(std::sync::atomic::Ordering::Acquire)) => {
                    list.keep(&e.keep.resource);
                    e.gpu
                }
                Some(_) => {
                    unready += 1;
                    0
                }
                None => {
                    unknown += 1;
                    0
                }
            };
            let native = accel::with_blas(d, blas);
            // SAFETY: the upload mapping holds `count` descriptions.
            unsafe { std::ptr::copy_nonoverlapping(native.as_ptr(), data.add(i * accel::INSTANCE_BYTES), accel::INSTANCE_BYTES) };
        }
    }
    COUNTS[INSTANCES].fetch_add(u64::from(b.count), Relaxed);
    COUNTS[UNKNOWN].fetch_add(unknown + unready, Relaxed);
    static FIRST_TOP: std::sync::Once = std::sync::Once::new();
    FIRST_TOP.call_once(|| {
        tracing::info!(
            dest = format_args!("{:#x}", b.dest),
            count = b.count,
            flags = format_args!("{:#x}", b.flags),
            unknown,
            unready,
            "ray tracing (VICTORY_RT_DXR): first native top-level build"
        );
    });
    // SAFETY: a live buffer.
    let at = unsafe { upload.GetGPUVirtualAddress() };
    list.keep(&upload);
    let flags = host_build_flags(b.flags);
    let inputs = accel::top_inputs(at, b.count, flags);
    record(device, list, list4, b, &inputs, false, same_batch)
}

fn record(
    device: &ID3D12Device5,
    list: &crate::host::HostList,
    list4: &ID3D12GraphicsCommandList4,
    b: &DxrBuild,
    inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
    bottom: bool,
    same_batch: &[u64],
) -> bool {
    // In-place DXR 1.1 BLAS refit (`D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE = 0x20`):
    // when updating an existing ready `ALLOW_UPDATE` BLAS in place (`source == dest`),
    // reuse its host buffer and allocate only the smaller update scratch.
    const ALLOW_UPDATE: u32 = 0x01;
    const PERFORM_UPDATE: u32 = 0x20;
    if bottom && (b.flags & PERFORM_UPDATE) != 0 && b.source != 0 && b.source == b.dest {
        let existing = {
            let s = SCENE.lock().unwrap_or_else(|e| e.into_inner());
            s.get(b.source)
                .filter(|e| {
                    e.bottom
                        && e.keep.allow_update
                        && e.bytes > 0
                        && (same_batch.contains(&b.source)
                            || e.keep.ready.load(std::sync::atomic::Ordering::Acquire))
                })
                .map(|e| (e.keep.resource.clone(), e.gpu, e.bytes))
        };
        if let Some((res, gpu, bytes)) = existing {
            let mut upd_inputs = *inputs;
            upd_inputs.Flags = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(
                (upd_inputs.Flags.0 as u32 | ALLOW_UPDATE | PERFORM_UPDATE) as i32,
            );
            if let Some(scratch) = accel::update_batched_one(device, list4, &upd_inputs, &res, gpu, bytes) {
                list.keep(&scratch);
                list.keep(&res);
                COUNTS[UPDATED].fetch_add(1, Relaxed);
                return true;
            }
        }
    }
    {
        let s = SCENE.lock().unwrap_or_else(|e| e.into_inner());
        if s.bytes() >= budget() {
            COUNTS[OVER].fetch_add(1, Relaxed);
            return false;
        }
    }
    let Some(built) = accel::build_batched_one(device, list4, inputs) else {
        refuse("no sizes or no card memory", b.dest);
        return false;
    };
    list.keep(&built.scratch);
    list.keep(&built.result);
    let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ready_at_submit = ready.clone();
    list.defer_host(move || {
        ready_at_submit.store(true, std::sync::atomic::Ordering::Release);
    });
    COUNTS[if bottom { BOTTOM } else { TOP }].fetch_add(1, Relaxed);
    let allow_update = (inputs.Flags.0 as u32 & ALLOW_UPDATE) != 0;
    let entry = scene::Entry {
        extent: b.extent,
        gpu: built.gpu,
        bytes: built.bytes,
        bottom,
        frame: crate::frame::current(),
        keep: Kept { resource: built.result, ready, allow_update },
    };
    let gone = SCENE.lock().unwrap_or_else(|e| e.into_inner()).insert(b.dest, entry);
    for e in gone {
        crate::host::retire(e.keep);
    }
    true
}

/// The line every 10 s.
fn report() {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = crate::host::now_ms();
    let last = LAST.load(Relaxed);
    if now < last + 10_000 || LAST.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let s = SCENE.lock().unwrap_or_else(|e| e.into_inner());
    let (bottoms, tops) = s.counts();
    tracing::info!(
        bottom_levels = bottoms,
        top_levels = tops,
        mb = s.bytes() >> 20,
        built_bottom = COUNTS[BOTTOM].load(Relaxed),
        updated_bottom = COUNTS[UPDATED].load(Relaxed),
        built_top = COUNTS[TOP].load(Relaxed),
        triangles = COUNTS[TRIANGLES].load(Relaxed),
        instances = COUNTS[INSTANCES].load(Relaxed),
        instances_unknown = COUNTS[UNKNOWN].load(Relaxed),
        refused = COUNTS[REFUSED].load(Relaxed),
        over_budget = COUNTS[OVER].load(Relaxed),
        paced = COUNTS[PACED].load(Relaxed),
        "ray tracing (VICTORY_RT_DXR): native structures"
    );
}
