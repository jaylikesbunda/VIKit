//! Native structures on the card: a bottom level from 16-bit indices (the
//! format the title's builds name as `R16_TYPELESS`), a top level of two
//! instances, and inline ray queries (SM 6.5) against them. Needs a card
//! with ray-tracing tier 1.1 and the Windows SDK's `dxc.exe`
//! (`VICTORY_HOST_DXC` to name another); without either it says so and passes.

use super::{accel, geometry};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

const SHADER: &str = r#"
#define RS "SRV(t0), SRV(t1), UAV(u0), UAV(u1)"
RaytracingAccelerationStructure scene : register(t0);
struct Ray { float3 o; float tmax; float3 d; float pad; };
StructuredBuffer<Ray> rays : register(t1);
RWStructuredBuffer<uint4> hits : register(u0);
RWStructuredBuffer<uint2> ids : register(u1);
[RootSignature(RS)]
[numthreads(8, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    RayDesc r;
    r.Origin = rays[i].o; r.Direction = rays[i].d; r.TMin = 0.0; r.TMax = rays[i].tmax;
    RayQuery<RAY_FLAG_FORCE_OPAQUE> q;
    q.TraceRayInline(scene, 0, 0xff, r);
    q.Proceed();
    if (q.CommittedStatus() == COMMITTED_TRIANGLE_HIT) {
        float2 b = q.CommittedTriangleBarycentrics();
        hits[i] = uint4(1, asuint(q.CommittedRayT()), asuint(b.x), asuint(b.y));
        ids[i] = uint2(q.CommittedInstanceID(), q.CommittedPrimitiveIndex());
    } else {
        hits[i] = uint4(0, 0, 0, 0);
        ids[i] = uint2(0xffffffff, 0xffffffff);
    }
}
"#;

fn dxc() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("VICTORY_HOST_DXC") {
        return Some(p.into());
    }
    let root = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut found: Vec<_> = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path().join(r"x64\dxc.exe")).filter(|p| p.is_file()).collect();
    found.sort();
    found.pop()
}

fn compile(source: &str) -> Option<Vec<u8>> {
    let dxc = dxc()?;
    let dir = std::env::temp_dir().join(format!("victory-dxr-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let (input, output) = (dir.join("rayquery.hlsl"), dir.join("rayquery.cso"));
    std::fs::write(&input, source).ok()?;
    let run = std::process::Command::new(dxc).args(["-nologo", "-T", "cs_6_5", "-E", "main", "-Fo"]).arg(&output).arg(&input).output().ok()?;
    if !run.status.success() {
        eprintln!("dxc failed: {}", String::from_utf8_lossy(&run.stderr));
        return None;
    }
    let bytes = std::fs::read(&output).ok();
    let _ = std::fs::remove_dir_all(&dir);
    bytes
}

fn upload(device: &ID3D12Device, bytes: &[u8]) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: (bytes.len() as u64).max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation and a write into the mapping we asked for.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut made).unwrap();
        let made = made.unwrap();
        let mut at = std::ptr::null_mut();
        made.Map(0, None, Some(&mut at)).unwrap();
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
        made.Unmap(0, None);
        made
    }
}

fn readback(device: &ID3D12Device, len: u64) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: len,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made) }.unwrap();
    made.unwrap()
}

fn transition(list: &ID3D12GraphicsCommandList4, r: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer, never released through this copy.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    // SAFETY: an open list and a live resource.
    unsafe { list.ResourceBarrier(&[barrier]) };
}

fn bytes_of<T: Copy>(v: &[T]) -> Vec<u8> {
    // SAFETY: plain numbers read as bytes.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), std::mem::size_of_val(v)) }.to_vec()
}

#[test]
fn ray_queries_hit_native_structures_built_from_title_style_geometry() {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: the default adapter.
    if unsafe { windows::Win32::Graphics::Direct3D12::D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
        eprintln!("dxr test: no D3D12 device");
        return;
    }
    let device = device.unwrap();
    if !accel::supported(&device) {
        eprintln!("dxr test: no ray-tracing tier 1.1");
        return;
    }
    let Some(shader) = compile(SHADER) else {
        eprintln!("dxr test: no dxc.exe (Windows SDK) to compile the ray-query shader");
        return;
    };
    let device5: ID3D12Device5 = device.cast().unwrap();

    // Two triangles at z = 5, indexed with 16-bit indices: the console's
    // description says R16_TYPELESS (53), which the host takes as R16_UINT.
    let vertices: [[f32; 3]; 6] = [[0., 0., 5.], [1., 0., 5.], [0., 1., 5.], [2., 0., 5.], [3., 0., 5.], [2., 1., 5.]];
    let indices: [u16; 6] = [0, 1, 2, 3, 4, 5];
    let vb = upload(&device, &bytes_of(&vertices));
    let ib = upload(&device, &bytes_of(&indices));
    // SAFETY: live buffers.
    let (vb_at, ib_at) = unsafe { (vb.GetGPUVirtualAddress(), ib.GetGPUVirtualAddress()) };
    let mut record = Vec::new();
    for d in [0u32, 1, 0, 0, 53, 6, 6, 6] {
        record.extend_from_slice(&d.to_le_bytes());
    }
    record.extend_from_slice(&0x1000u64.to_le_bytes()); // title index address (replaced)
    record.extend_from_slice(&0x2000u64.to_le_bytes()); // title vertex address (replaced)
    record.extend_from_slice(&12u64.to_le_bytes());
    let t = geometry::parse(&record).unwrap();
    let geometry = [accel::triangles(t.flags, 0, t.index_format, t.index_count, ib_at, t.vertex_format, t.vertex_count, vb_at, t.vertex_stride)];

    // SAFETY: plain creation of a queue, allocator, list and fence.
    let (queue, allocator, list, fence): (ID3D12CommandQueue, ID3D12CommandAllocator, ID3D12GraphicsCommandList4, ID3D12Fence) = unsafe {
        let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        (queue, allocator, list.cast().unwrap(), device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap())
    };

    let blas = accel::build(&device5, &list, &accel::bottom_inputs(&geometry, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE)).unwrap();
    // Two instances: as built (id 7), and moved by (+10, 0, +5) (id 9).
    let identity = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.];
    let moved = [1., 0., 0., 10., 0., 1., 0., 0., 0., 0., 1., 5.];
    // The console's instances name its own bottom level: replaced as the
    // runtime does.
    let console_blas = 0x9_63c7_3300u64;
    let mut instances = Vec::new();
    for (transform, id) in [(identity, 7), (moved, 9)] {
        let console = accel::instance(transform, id, 0xff, 0, 0, console_blas);
        assert_eq!(accel::instance_blas(&console), console_blas);
        instances.extend_from_slice(&accel::with_blas(&console, blas.gpu));
    }
    // Verify null-BLAS sanitization zeros the whole instance desc, non-finite
    // transform entries are zeroed, and non-null masks flags.
    let dirty = accel::instance(identity, 7, 0xff, 0, 0xf3, console_blas);
    assert_eq!(accel::with_blas(&dirty, 0), [0u8; accel::INSTANCE_BYTES]);
    let mut nan_xform = identity;
    nan_xform[3] = f32::NAN;
    let nan_inst = accel::instance(nan_xform, 7, 0xff, 0, 0, console_blas);
    assert_eq!(accel::with_blas(&nan_inst, blas.gpu), [0u8; accel::INSTANCE_BYTES]);
    let clean = accel::with_blas(&dirty, blas.gpu);
    assert_eq!(clean[55], 0x03);
    assert_eq!(super::host_build_flags(0x0f).0, 0x09); // ALLOW_UPDATE | PREFER_FAST_BUILD (drops TRACE)
    assert_eq!(super::host_build_flags(0x0a).0, 0x08); // PREFER_FAST_BUILD (drops COMPACTION)
    let instance_buffer = upload(&device, &instances);
    // SAFETY: a live buffer.
    let tlas = accel::build(&device5, &list, &accel::top_inputs(unsafe { instance_buffer.GetGPUVirtualAddress() }, 2, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_NONE)).unwrap();

    // Rays along +z: two into the first instance's triangles, one into the
    // moved instance, one past everything, one stopped short by its tmax.
    let rays: [[f32; 8]; 5] = [
        [0.25, 0.25, 0., 100., 0., 0., 1., 0.],
        [2.5, 0.25, 0., 100., 0., 0., 1., 0.],
        [10.25, 0.5, 0., 100., 0., 0., 1., 0.],
        [5., 5., 0., 100., 0., 0., 1., 0.],
        [0.25, 0.25, 0., 4.9, 0., 0., 1., 0.],
    ];
    let mut padded = rays.to_vec();
    padded.resize(8, [0., 0., 0., 0., 0., 0., 1., 0.]); // (misses: a zero-length ray at the origin side)
    for r in padded.iter_mut().skip(rays.len()) {
        r[3] = 0.0;
    }
    let ray_buffer = upload(&device, &bytes_of(&padded));
    let hits = accel::buffer(&device, 8 * 16, D3D12_RESOURCE_STATE_UNORDERED_ACCESS).unwrap();
    let ids = accel::buffer(&device, 8 * 8, D3D12_RESOURCE_STATE_UNORDERED_ACCESS).unwrap();
    let (hits_back, ids_back) = (readback(&device, 8 * 16), readback(&device, 8 * 8));

    // SAFETY: the compiled shader carries its root signature; every buffer
    // named lives until the fence below.
    unsafe {
        let signature: ID3D12RootSignature = device.CreateRootSignature(0, &shader).unwrap();
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&signature),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: shader.as_ptr().cast(), BytecodeLength: shader.len() },
            ..Default::default()
        };
        let pso: ID3D12PipelineState = device.CreateComputePipelineState(&desc).unwrap();
        list.SetComputeRootSignature(&signature);
        list.SetPipelineState(&pso);
        list.SetComputeRootShaderResourceView(0, tlas.gpu);
        list.SetComputeRootShaderResourceView(1, ray_buffer.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(2, hits.GetGPUVirtualAddress());
        list.SetComputeRootUnorderedAccessView(3, ids.GetGPUVirtualAddress());
        list.Dispatch(1, 1, 1);
        for r in [&hits, &ids] {
            transition(&list, r, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
        }
        list.CopyBufferRegion(&hits_back, 0, &hits, 0, 8 * 16);
        list.CopyBufferRegion(&ids_back, 0, &ids, 0, 8 * 8);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        let event = windows::Win32::System::Threading::CreateEventW(None, false, false, None).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        windows::Win32::System::Threading::WaitForSingleObject(event, 10_000);
        assert!(device.GetDeviceRemovedReason().is_ok(), "device removed");
        drop((pso, allocator, blas.scratch, tlas.scratch, blas.result, tlas.result));
    }
    let read = |r: &ID3D12Resource, len: usize| -> Vec<u32> {
        let mut at = std::ptr::null_mut();
        // SAFETY: a readback buffer the fence says is written.
        unsafe {
            r.Map(0, None, Some(&mut at)).unwrap();
            let out = std::slice::from_raw_parts(at.cast::<u32>(), len / 4).to_vec();
            r.Unmap(0, None);
            out
        }
    };
    let (h, i) = (read(&hits_back, 8 * 16), read(&ids_back, 8 * 8));
    let f = |bits: u32| f32::from_bits(bits);
    // (hit, t, u, v, instance id, primitive)
    let want: [(u32, f32, f32, f32, u32, u32); 5] = [
        (1, 5.0, 0.25, 0.25, 7, 0),
        (1, 5.0, 0.5, 0.25, 7, 1),
        (1, 10.0, 0.25, 0.5, 9, 0),
        (0, 0.0, 0.0, 0.0, u32::MAX, u32::MAX),
        (0, 0.0, 0.0, 0.0, u32::MAX, u32::MAX),
    ];
    for (n, w) in want.iter().enumerate() {
        let got = (h[n * 4], f(h[n * 4 + 1]), f(h[n * 4 + 2]), f(h[n * 4 + 3]), i[n * 2], i[n * 2 + 1]);
        eprintln!("ray {n}: {got:?}");
        assert_eq!(got.0, w.0, "ray {n} hit");
        assert_eq!((got.4, got.5), (w.4, w.5), "ray {n} ids");
        assert!((got.1 - w.1).abs() <= 1e-4 && (got.2 - w.2).abs() <= 1e-5 && (got.3 - w.3).abs() <= 1e-5, "ray {n}: {got:?} against {w:?}");
    }
}

#[test]
fn blas_perform_update_refits_in_place_on_device() {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: default adapter query.
    if unsafe { windows::Win32::Graphics::Direct3D12::D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.is_err() {
        return;
    }
    let device = device.unwrap();
    if !accel::supported(&device) {
        return;
    }
    let device5: ID3D12Device5 = device.cast().unwrap();
    // Initial triangle at z = 5, then refitted to z = 8 in place.
    let v0: [[f32; 3]; 3] = [[0., 0., 5.], [1., 0., 5.], [0., 1., 5.]];
    let v1: [[f32; 3]; 3] = [[0., 0., 8.], [1., 0., 8.], [0., 1., 8.]];
    let vb0 = upload(&device, &bytes_of(&v0));
    let vb1 = upload(&device, &bytes_of(&v1));
    // SAFETY: live upload buffers.
    let (vb0_gpu, vb1_gpu) = unsafe { (vb0.GetGPUVirtualAddress(), vb1.GetGPUVirtualAddress()) };
    let g0 = [accel::triangles(1, 0, 0, 0, 0, 6, 3, vb0_gpu, 12)];
    let g1 = [accel::triangles(1, 0, 0, 0, 0, 6, 3, vb1_gpu, 12)];

    let (queue, allocator, list, fence): (ID3D12CommandQueue, ID3D12CommandAllocator, ID3D12GraphicsCommandList4, ID3D12Fence) = unsafe {
        let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        (queue, allocator, list.cast().unwrap(), device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap())
    };
    let build_flags = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE
        | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD;
    let blas = accel::build(&device5, &list, &accel::bottom_inputs(&g0, build_flags)).unwrap();
    let upd_flags = build_flags | D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE;
    let upd_scratch = accel::update(&device5, &list, &accel::bottom_inputs(&g1, upd_flags), &blas.result, blas.gpu, blas.bytes)
        .expect("in-place PERFORM_UPDATE refit should succeed");
    unsafe {
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        let event = windows::Win32::System::Threading::CreateEventW(None, false, false, None).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        windows::Win32::System::Threading::WaitForSingleObject(event, 10_000);
        assert!(device.GetDeviceRemovedReason().is_ok(), "device removed during BLAS PERFORM_UPDATE");
        drop((upd_scratch, blas.scratch, blas.result, allocator));
    }
}
