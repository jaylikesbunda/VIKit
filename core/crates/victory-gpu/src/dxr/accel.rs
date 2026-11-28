//! Building DXR 1.1 structures on the host: a result buffer and a scratch
//! buffer per build, recorded on a list the caller keeps them alive for.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

/// Bytes of a `D3D12_RAYTRACING_INSTANCE_DESC`.
pub(crate) const INSTANCE_BYTES: usize = 64;

/// A structure recorded on a list: the result (in the acceleration-structure
/// state) and the scratch, which must live until the list has run.
pub(crate) struct Built {
    pub result: ID3D12Resource,
    pub scratch: ID3D12Resource,
    pub gpu: u64,
    pub bytes: u64,
}

/// Whether the device can build and trace DXR 1.1 (inline ray queries).
pub(crate) fn supported(device: &ID3D12Device) -> bool {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    // SAFETY: a sized plain query.
    let ok = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS5,
            (&raw mut options).cast(),
            size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS5>() as u32,
        )
    }
    .is_ok();
    ok && options.RaytracingTier.0 >= D3D12_RAYTRACING_TIER_1_1.0
}

/// A default-heap buffer for unordered access, in `state`.
pub(crate) fn buffer(device: &ID3D12Device, bytes: u64, state: D3D12_RESOURCE_STATES) -> Option<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(256).next_multiple_of(D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BYTE_ALIGNMENT as u64),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation from valid descriptions.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.ok()?;
    made
}

/// Records a build of `inputs` on `list` (its own result and scratch), and
/// optionally a UAV barrier so later reads see it. `None`: no sizes or no memory.
pub(crate) fn build(
    device: &ID3D12Device5,
    list: &ID3D12GraphicsCommandList4,
    inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
) -> Option<Built> {
    build_inner(device, list, inputs, true)
}

/// As [`build`], omitting the per-structure UAV barrier so a batch of
/// disjoint bottom-level builds can share a single UAV barrier at batch end.
pub(crate) fn build_batched_one(
    device: &ID3D12Device5,
    list: &ID3D12GraphicsCommandList4,
    inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
) -> Option<Built> {
    build_inner(device, list, inputs, false)
}

fn build_inner(
    device: &ID3D12Device5,
    list: &ID3D12GraphicsCommandList4,
    inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
    barrier: bool,
) -> Option<Built> {
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: valid inputs whose pointers outlive the call.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info) };
    if info.ResultDataMaxSizeInBytes == 0 {
        return None;
    }
    let plain: ID3D12Device = windows::core::Interface::cast(device).ok()?;
    let result = buffer(&plain, info.ResultDataMaxSizeInBytes, D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE)?;
    let scratch = buffer(&plain, info.ScratchDataSizeInBytes.max(info.UpdateScratchDataSizeInBytes), D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
    // SAFETY: live buffers.
    let (gpu, scratch_gpu) = unsafe { (result.GetGPUVirtualAddress(), scratch.GetGPUVirtualAddress()) };
    let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
        DestAccelerationStructureData: gpu,
        Inputs: *inputs,
        SourceAccelerationStructureData: 0,
        ScratchAccelerationStructureData: scratch_gpu,
    };
    // SAFETY: the description's buffers are ours and alive; the inputs'
    // geometry or instances are the caller's, alive until the list runs.
    unsafe {
        list.BuildRaytracingAccelerationStructure(&desc, None);
        if barrier {
            // (A barrier on all unordered access: a top level built next reads it.)
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
        }
    }
    Some(Built { result, scratch, gpu, bytes: info.ResultDataMaxSizeInBytes })
}

/// Records an in-place DXR 1.1 refit (`PERFORM_UPDATE`) of an existing
/// `ALLOW_UPDATE` acceleration structure, allocating only the smaller
/// `UpdateScratchDataSizeInBytes` scratch buffer. `None`: caller should fall
/// back to a fresh [`build`].
pub(crate) fn update(
    device: &ID3D12Device5,
    list: &ID3D12GraphicsCommandList4,
    inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
    existing: &ID3D12Resource,
    existing_gpu: u64,
    existing_bytes: u64,
) -> Option<ID3D12Resource> {
    update_inner(device, list, inputs, existing, existing_gpu, existing_bytes, true)
}

/// As [`update`], omitting the per-structure UAV barrier for batched updates.
pub(crate) fn update_batched_one(
    device: &ID3D12Device5,
    list: &ID3D12GraphicsCommandList4,
    inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
    existing: &ID3D12Resource,
    existing_gpu: u64,
    existing_bytes: u64,
) -> Option<ID3D12Resource> {
    update_inner(device, list, inputs, existing, existing_gpu, existing_bytes, false)
}

fn update_inner(
    device: &ID3D12Device5,
    list: &ID3D12GraphicsCommandList4,
    inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
    existing: &ID3D12Resource,
    existing_gpu: u64,
    existing_bytes: u64,
    barrier: bool,
) -> Option<ID3D12Resource> {
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: valid inputs whose pointers outlive the call.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info) };
    if info.ResultDataMaxSizeInBytes == 0 || info.ResultDataMaxSizeInBytes > existing_bytes {
        return None;
    }
    let scratch_bytes = info.UpdateScratchDataSizeInBytes.max(256);
    let plain: ID3D12Device = windows::core::Interface::cast(device).ok()?;
    let scratch = buffer(&plain, scratch_bytes, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
    // SAFETY: live buffers.
    let scratch_gpu = unsafe { scratch.GetGPUVirtualAddress() };
    let _ = existing;
    let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
        DestAccelerationStructureData: existing_gpu,
        Inputs: *inputs,
        SourceAccelerationStructureData: existing_gpu,
        ScratchAccelerationStructureData: scratch_gpu,
    };
    // SAFETY: `existing` and `scratch` are live; caller keeps both until submission finishes.
    unsafe {
        list.BuildRaytracingAccelerationStructure(&desc, None);
        if barrier {
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
        }
    }
    Some(scratch)
}

/// Inputs of a bottom level over `geometry` (an array of descriptions).
pub(crate) fn bottom_inputs(geometry: &[D3D12_RAYTRACING_GEOMETRY_DESC], flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS) -> D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
        Flags: flags,
        NumDescs: geometry.len() as u32,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: geometry.as_ptr() },
    }
}

/// Inputs of a top level over `count` instance descriptions at `instances`
/// (a GPU address, 16-byte aligned).
pub(crate) fn top_inputs(instances: u64, count: u32, flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS) -> D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        Flags: flags,
        NumDescs: count,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: instances },
    }
}

/// A triangle geometry description from host addresses.
#[allow(clippy::too_many_arguments)]
pub(crate) fn triangles(
    flags: u32,
    transform: u64,
    index_format: u32,
    index_count: u32,
    index_buffer: u64,
    vertex_format: u32,
    vertex_count: u32,
    vertex_buffer: u64,
    vertex_stride: u64,
) -> D3D12_RAYTRACING_GEOMETRY_DESC {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
    D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32 & 3),
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                Transform3x4: transform,
                IndexFormat: DXGI_FORMAT(index_format as i32),
                VertexFormat: DXGI_FORMAT(vertex_format as i32),
                IndexCount: if index_format == 0 { 0 } else { index_count },
                VertexCount: vertex_count,
                IndexBuffer: if index_format == 0 { 0 } else { index_buffer },
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: vertex_buffer, StrideInBytes: vertex_stride },
            },
        },
    }
}

/// An instance description: a row-major 3x4 transform, id, mask, flags and
/// the native bottom level's address.
pub(crate) fn instance(transform: [f32; 12], id: u32, mask: u8, contribution: u32, flags: u8, blas: u64) -> [u8; INSTANCE_BYTES] {
    let mut out = [0u8; INSTANCE_BYTES];
    for (i, f) in transform.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
    }
    out[48..52].copy_from_slice(&((id & 0xff_ffff) | (u32::from(mask) << 24)).to_le_bytes());
    out[52..56].copy_from_slice(&((contribution & 0xff_ffff) | (u32::from(flags) << 24)).to_le_bytes());
    out[56..64].copy_from_slice(&blas.to_le_bytes());
    out
}

/// The bottom level a 64-byte instance description names, and the same
/// description naming `blas` instead.
pub(crate) fn instance_blas(desc: &[u8]) -> u64 {
    u64::from_le_bytes(desc[56..64].try_into().unwrap_or_default())
}

pub(crate) fn with_blas(desc: &[u8], blas: u64) -> [u8; INSTANCE_BYTES] {
    if blas == 0 {
        // Inactive instance: zero the whole record so stale or GPU-written
        // memory never feeds NaNs or invalid flags into the TLAS build.
        return [0u8; INSTANCE_BYTES];
    }
    // Reject non-finite transform entries (NaN / Inf) — NVIDIA DXR can hang
    // (`0x887A0006`) if a TLAS instance carries a non-finite 3x4 matrix.
    for i in 0..12 {
        let f = f32::from_le_bytes(desc[i * 4..i * 4 + 4].try_into().unwrap_or_default());
        if !f.is_finite() {
            return [0u8; INSTANCE_BYTES];
        }
    }
    let mut out = [0u8; INSTANCE_BYTES];
    out.copy_from_slice(&desc[..INSTANCE_BYTES]);
    // Mask instance flags (high byte of dword 13) to valid PC DXR 1.1 bits.
    out[55] &= 0x0f;
    out[56..64].copy_from_slice(&blas.to_le_bytes());
    out
}
