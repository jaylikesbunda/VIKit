//! Offline pricing of the per-draw recording path, for
//! `I:\GTA6\reference\notes\per-draw-cost-20261212.md`.
//!
//! Two halves, both `#[ignore]`d so CI never runs them:
//!
//! * `bench_perdraw_d3d12` — a real device (the first adapter D3D12 offers)
//!   with an open direct list. It prices the host calls one draw causes: the
//!   descriptor view creations a title fill may make, a table copy, the root
//!   argument sets, the input assembly, the draw itself and a barrier. It then
//!   replays the counters' mixture for one draw 4,500 times and prints the
//!   composite in microseconds a draw.
//! * `bench_perdraw_walk` — no device. It prices the table entry walk (`State::stand`'s
//!   carry run and per-entry path), the 32-byte record read and decode, the
//!   decoded layout entries, the raw record cache probe, the lane hand-off and
//!   the intercept's queue test. All numbers are nanoseconds a call or a
//!   draw, from the calling thread's TSC.
//!
//! Run one at a time in release (no title, no game files):
//!
//! `cargo test -p larp-gpu --lib --release perdrawbench:: -- --ignored --nocapture`

use std::time::Instant;

use windows::Win32::Foundation::{CloseHandle, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{Interface, PCSTR, s};

// ---------------------------------------------------------------- timing ---

/// The time stamp counter: the CPU's invariant clock on every host this runs
/// on (the same clock `larp-gpu` reads for its own zone counters).
fn tsc() -> u64 {
    // SAFETY: reads the counter, no memory.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// TSC ticks a second, measured on this thread (a sleeping thread ticks 0).
fn tsc_hz() -> f64 {
    let at = Instant::now();
    let before = tsc();
    while at.elapsed() < std::time::Duration::from_millis(100) {
        std::hint::spin_loop();
    }
    (tsc() - before) as f64 / at.elapsed().as_secs_f64()
}

fn ns(ticks: u64, hz: f64) -> f64 {
    ticks as f64 * 1e9 / hz
}

/// (median, p95) of a batch's per-call ticks.
fn stats(mut v: Vec<f64>) -> (f64, f64) {
    assert!(!v.is_empty());
    v.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
    (v[v.len() / 2], v[(v.len() * 95 / 100).min(v.len() - 1)])
}

/// `f` `rounds` times, each time `repeat` calls; the median and p95
/// nanoseconds a call, and the mean.
fn per_call(repeat: usize, rounds: usize, hz: f64, mut f: impl FnMut()) -> (f64, f64, f64) {
    let mut per = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let t0 = tsc();
        for _ in 0..repeat {
            f();
        }
        per.push(ns((tsc() - t0) as u64, hz) / repeat as f64);
    }
    let mean = per.iter().sum::<f64>() / per.len() as f64;
    let (median, p95) = stats(per);
    (median, p95, mean)
}

// ------------------------------------------------------------- D3D12 side ---

const VS: &str = r#"
struct O { float4 pos : SV_Position; };
O main(uint id : SV_VertexID) {
    O o;
    float2 p = float2((id << 1) & 2, id & 2);
    o.pos = float4(p * 2 - 1, 0, 1);
    o.pos.y = -o.pos.y;
    return o;
}
"#;

const PS: &str = r#"
float4 main(float4 pos : SV_Position) : SV_Target {
    return float4(frac(pos.xy * 0.001), 0, 1);
}
"#;

fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Vec<u8> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: a source string that outlives the call and empty defines.
    let result = unsafe {
        D3DCompile(source.as_ptr().cast(), source.len(), PCSTR::null(), None, None, entry, target, 0, 0, &mut code, Some(&mut errors))
    };
    if let Err(e) = result {
        let message = errors.map(|b| unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())).into_owned()
        });
        panic!("shader compilation failed: {e}: {message:?}");
    }
    let code = code.expect("compiled shader");
    // SAFETY: the blob is alive and its bytes are readable.
    unsafe { std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize()) }.to_vec()
}

fn root_signature(device: &ID3D12Device) -> ID3D12RootSignature {
    let ranges = [D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 8,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    }];
    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 1, Num32BitValues: 16 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 { DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: ranges.as_ptr() } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
            Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 20, RegisterSpace: 0 } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 20, RegisterSpace: 0 } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };
    let mut blob: Option<ID3DBlob> = None;
    // SAFETY: a valid description and out pointer.
    unsafe { D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None) }.expect("root signature");
    let blob = blob.expect("root signature blob");
    // SAFETY: blob alive, bytes readable.
    let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) };
    // SAFETY: a device and a serialized signature.
    unsafe { device.CreateRootSignature(0, bytes) }.expect("root signature object")
}

fn graphics_pso(device: &ID3D12Device, root: &ID3D12RootSignature, vs: &[u8], ps: &[u8]) -> ID3D12PipelineState {
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: a live root signature, borrowed for the call.
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.as_ptr().cast(), BytecodeLength: vs.len() },
        PS: D3D12_SHADER_BYTECODE { pShaderBytecode: ps.as_ptr().cast(), BytecodeLength: ps.len() },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        SampleMask: u32::MAX,
        ..Default::default()
    };
    desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.RasterizerState = D3D12_RASTERIZER_DESC {
        FillMode: D3D12_FILL_MODE_SOLID,
        CullMode: D3D12_CULL_MODE_NONE,
        DepthClipEnable: true.into(),
        ..Default::default()
    };
    desc.DepthStencilState = D3D12_DEPTH_STENCIL_DESC {
        DepthEnable: false.into(),
        DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ZERO,
        DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        StencilEnable: false.into(),
        ..Default::default()
    };
    desc.BlendState = D3D12_BLEND_DESC {
        AlphaToCoverageEnable: false.into(),
        IndependentBlendEnable: false.into(),
        RenderTarget: [D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: false.into(),
            LogicOpEnable: false.into(),
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_ZERO,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_ZERO,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        }; 8],
    };
    // SAFETY: a device and a complete description.
    unsafe { device.CreateGraphicsPipelineState(&desc) }.expect("graphics pipeline")
}

fn buffer(device: &ID3D12Device, bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> (ID3D12Resource, D3D12_RESOURCE_STATES) {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: plain committed resource creation.
    unsafe {
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut res)
            .expect("buffer");
    }
    (res.expect("buffer"), D3D12_RESOURCE_STATE_COMMON)
}

fn texture(device: &ID3D12Device) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 256,
        Height: 256,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        ..Default::default()
    };
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: plain committed resource creation.
    unsafe {
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, None, &mut res)
            .expect("texture");
    }
    res.expect("texture")
}

fn view_heap(device: &ID3D12Device, count: u32) -> (ID3D12DescriptorHeap, usize, u64, u32) {
    // SAFETY: plain heap creation.
    let heap: ID3D12DescriptorHeap = unsafe {
        device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: count,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .expect("view heap")
    };
    // SAFETY: queries of our heap.
    let (cpu, gpu, step) = unsafe {
        (
            heap.GetCPUDescriptorHandleForHeapStart().ptr as usize,
            heap.GetGPUDescriptorHandleForHeapStart().ptr,
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV),
        )
    };
    (heap, cpu, gpu, step)
}

/// One draw's host calls on a real device, priced one by one.
#[test]
#[ignore = "needs a D3D12 device"]
fn bench_perdraw_d3d12() {
    let hz = tsc_hz();
    // SAFETY: a plain device creation; the first adapter D3D12 offers.
    let mut device: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device) }.expect("a D3D12 device");
    let device = device.expect("a D3D12 device");
    // The adapter, so the note can say which device the prices are from.
    // SAFETY: our device and its adapter.
    if let Ok(factory) = unsafe { windows::Win32::Graphics::Dxgi::CreateDXGIFactory2::<windows::Win32::Graphics::Dxgi::IDXGIFactory4>(windows::Win32::Graphics::Dxgi::DXGI_CREATE_FACTORY_FLAGS(0)) } {
        // SAFETY: the device's LUID.
        let luid = unsafe { device.GetAdapterLuid() };
        if let Ok(adapter) = unsafe { factory.EnumAdapterByLuid::<windows::Win32::Graphics::Dxgi::IDXGIAdapter1>(luid) }
            && let Ok(desc) = unsafe { adapter.GetDesc() }
        {
            println!("perdraw d3d12: adapter {}", String::from_utf16_lossy(&desc.Description).trim_end_matches('\0'));
        }
    }
    let root = root_signature(&device);
    let root2 = root_signature(&device);
    let vs = compile(VS, s!("main"), s!("vs_5_0"));
    let ps = compile(PS, s!("main"), s!("ps_5_0"));
    let pso = graphics_pso(&device, &root, &vs, &ps);
    let pso2 = graphics_pso(&device, &root, &vs, &ps);
    
    let (raw, _) = buffer(&device, 1 << 16, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    let tex = texture(&device);
    let (heap, heap_cpu, heap_gpu, step) = view_heap(&device, 4096);
    // The table every draw binds: eight texture views.
    // SAFETY: our device, texture and heap.
    unsafe {
        for i in 0..8u32 {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: 0, ResourceMinLODClamp: 0.0 },
                },
            };
            device.CreateShaderResourceView(&tex, Some(&desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu + i as usize * step as usize });
        }
    }
    let table_gpu = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: heap_gpu };
    let allocator: ID3D12CommandAllocator =
        // SAFETY: plain allocator creation.
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.expect("allocator");
    let list: ID3D12GraphicsCommandList =
        // SAFETY: plain list creation.
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None) }.expect("list");
    // SAFETY: our list.
    unsafe { list.SetDescriptorHeaps(&[Some(heap.clone())]) };
    // SAFETY: our list and a live root signature.
    unsafe { list.SetGraphicsRootSignature(&root) };
    // SAFETY: our list.
    unsafe { list.SetPipelineState(&pso) };
    let view = D3D12_VERTEX_BUFFER_VIEW { BufferLocation: 0x1000, SizeInBytes: 64, StrideInBytes: 32 };
    // SAFETY: our list; the view names memory the list never runs over.
    unsafe { list.IASetVertexBuffers(0, Some(&[view])) };

    let close_and_reset = || {
        // SAFETY: our list and allocator, never executed.
        unsafe {
            list.Close().expect("close");
            allocator.Reset().expect("reset");
            list.Reset(&allocator, None).expect("reset list");
        }
    };

    const REPEAT: usize = 4000;
    const ROUNDS: usize = 12;

    // A view creation: the device makes one descriptor.
    let mut slot = 0u32;
    let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, PlaneSlice: 0, ResourceMinLODClamp: 0.0 },
        },
    };
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        slot = (slot + 1) % 2048;
        let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu + slot as usize * step as usize };
        // SAFETY: a slot of our heap, a live texture.
        unsafe { device.CreateShaderResourceView(&tex, Some(&srv), at) };
    });
    println!("perdraw d3d12: CreateShaderResourceView {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let cbv = D3D12_CONSTANT_BUFFER_VIEW_DESC { BufferLocation: 0, SizeInBytes: 256 };
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        slot = (slot + 1) % 2048;
        let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu + slot as usize * step as usize };
        // SAFETY: a slot of our heap.
        unsafe { device.CreateConstantBufferView(Some(&cbv), at) };
    });
    println!("perdraw d3d12: CreateConstantBufferView {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let uav = D3D12_UNORDERED_ACCESS_VIEW_DESC {
        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
        ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
        Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: 1024, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_NONE },
        },
    };
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        slot = (slot + 1) % 2048;
        let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu + slot as usize * step as usize };
        // SAFETY: a slot of our heap and a live buffer.
        unsafe { device.CreateUnorderedAccessView(&raw, None::<&ID3D12Resource>, Some(&uav), at) };
    });
    println!("perdraw d3d12: CreateUnorderedAccessView {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        let from = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu };
        let to = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu + 1024 * step as usize };
        // SAFETY: two runs of our heap, eight descriptors each.
        unsafe { device.CopyDescriptorsSimple(8, to, from, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
    });
    println!("perdraw d3d12: CopyDescriptorsSimple(8) {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    for n in [1u32, 2, 4, 16, 64] {
        let (m, p, a) = per_call(2000, 8, hz, || {
            let from = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu };
            let to = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap_cpu + 1024 * step as usize };
            // SAFETY: two runs of our heap, `n` descriptors each.
            unsafe { device.CopyDescriptorsSimple(n, to, from, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };
        });
        println!("perdraw d3d12: CopyDescriptorsSimple({n:<2}) {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");
    }
    // The CPU-side cost of the same bytes (the layer's own copies), for the
    // copy path's price against the device call's.
    let mut src = vec![0u64; 8 * 4];
    let mut dst = vec![0u64; 8 * 4];
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        dst.copy_from_slice(&src);
    });
    println!("perdraw d3d12: memcpy of 8 descriptors (256 B) {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");
    std::hint::black_box((&mut src, &mut dst));

    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        // SAFETY: our open list and heap.
        unsafe { list.SetDescriptorHeaps(&[Some(heap.clone())]) };
    });
    println!("perdraw d3d12: SetDescriptorHeaps {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let mut which = false;
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        which = !which;
        // SAFETY: our open list, a live pipeline.
        unsafe { list.SetPipelineState(if which { &pso } else { &pso2 }) };
    });
    println!("perdraw d3d12: SetPipelineState {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let mut which = false;
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        which = !which;
        // SAFETY: our open list, a live signature.
        unsafe { list.SetGraphicsRootSignature(if which { &root } else { &root2 }) };
    });
    println!("perdraw d3d12: SetGraphicsRootSignature {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        // SAFETY: our open list; the table is in the bound heap.
        unsafe { list.SetGraphicsRootDescriptorTable(1, table_gpu) };
    });
    println!("perdraw d3d12: SetGraphicsRootDescriptorTable {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let words = [0x3f80_0000u32; 16];
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        // SAFETY: our open list and a 16-dword parameter.
        unsafe { list.SetGraphicsRoot32BitConstants(0, 16, words.as_ptr().cast(), 0) };
    });
    println!("perdraw d3d12: SetGraphicsRoot32BitConstants(16) {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        // SAFETY: our open list and a view of live memory (never run over).
        unsafe { list.IASetVertexBuffers(0, Some(&[view])) };
    });
    println!("perdraw d3d12: IASetVertexBuffers {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let ib_view = D3D12_INDEX_BUFFER_VIEW { BufferLocation: 0x2000, SizeInBytes: 64, Format: DXGI_FORMAT_UNKNOWN };
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        // SAFETY: our open list and a view of live memory (never run over).
        unsafe { list.IASetIndexBuffer(Some(&ib_view)) };
    });
    println!("perdraw d3d12: IASetIndexBuffer {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        // SAFETY: our open list, a pipeline with no vertex input layout.
        unsafe { list.DrawInstanced(3, 1, 0, 0) };
    });
    println!("perdraw d3d12: DrawInstanced {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let mut global = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_ALL,
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
    };
    let groups = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_GLOBAL,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &mut global },
    }];
    let list7 = list.cast::<ID3D12GraphicsCommandList7>().expect("list 7");
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        // SAFETY: our open list and a live barrier group.
        unsafe { list7.Barrier(&groups) };
    });
    println!("perdraw d3d12: global enhanced barrier {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    let mut ub = D3D12_BUFFER_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
        SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
        AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        // SAFETY: a borrowed pointer the barrier never releases.
        pResource: unsafe { std::mem::transmute_copy(&raw) },
        Offset: 0,
        Size: u64::MAX,
    };
    let ub_groups = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_BUFFER,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: &mut ub },
    }];
    let (m, p, a) = per_call(REPEAT, ROUNDS, hz, || {
        // SAFETY: our open list and a live barrier group.
        unsafe { list7.Barrier(&ub_groups) };
    });
    println!("perdraw d3d12: buffer UAV barrier {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    // The composite: one draw's mixture, as the counters give it. Per draw:
    // 8/1 lane-queued host calls; 2 table root sets, 2.3 root views/constants,
    // 1.7 table binds, 2.0 root-constant blocks, 1.9 IA sets, 1 draw, 0.2
    // barriers; a pipeline and a root signature every third/eighth draw, the
    // heap once a list (1/26 draws).
    let composite = |hz: f64| {
        const DRAWS: usize = 4500;
        let t0 = tsc();
        for i in 0..DRAWS {
            if i % 26 == 0 {
                // SAFETY: our open list and heap.
                unsafe { list.SetDescriptorHeaps(&[Some(heap.clone())]) };
            }
            if i % 3 == 0 {
                // SAFETY: our open list, a live pipeline.
                unsafe { list.SetPipelineState(if i & 4 == 0 { &pso } else { &pso2 }) };
            }
            if i % 8 == 0 {
                // SAFETY: our open list, a live signature.
                unsafe { list.SetGraphicsRootSignature(if i & 8 == 0 { &root } else { &root2 }) };
            }
            // SAFETY: our open list and the table in the bound heap.
            unsafe {
                list.SetGraphicsRootDescriptorTable(1, table_gpu);
                list.SetGraphicsRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: table_gpu.ptr + 8 * u64::from(step) });
                list.SetGraphicsRoot32BitConstants(0, 16, words.as_ptr().cast(), 0);
                list.IASetVertexBuffers(0, Some(&[view]));
                list.DrawInstanced(3, 1, 0, 0);
            }
        }
        ns((tsc() - t0) as u64, hz) / DRAWS as f64 / 1000.0
    };
    let mut runs = Vec::new();
    for _ in 0..8 {
        close_and_reset();
        runs.push(composite(hz));
    }
    let (med, p95) = stats(runs.clone());
    println!("perdraw d3d12: composite host calls, one draw's mixture: {med:.3} us/draw (p95 {p95:.3}); runs {runs:?}");

    close_and_reset();
    // The list ran never: releasing it and the fence is enough.
    // SAFETY: our objects.
    unsafe {
        let _ = list.Close();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .expect("queue");
        queue.Signal(&fence, 1).expect("signal");
        if fence.GetCompletedValue() < 1 {
            let event = CreateEventW(None, false, false, None).expect("event");
            fence.SetEventOnCompletion(1, event).expect("completion");
            WaitForSingleObject(event, INFINITE);
            let _ = CloseHandle(event);
        }
    }
    let _ = RECT { left: 0, top: 0, right: 0, bottom: 0 };
}

// -------------------------------------------------------- the walk, no device ---

/// The record a table slot holds for a staged view: the tag, the view's index
/// and generation (kind 0, a table entry), and five carried words.
fn record(i: u32, generation: u32) -> [u64; 4] {
    let tag = u64::from(u32::from_le_bytes(*b"vVIE"));
    [
        tag | (u64::from(i) << 32),
        u64::from(generation),
        0x1234_5678_9abc_def0,
        0x0f0f_0f0f_0f0f_0f0f,
    ]
}

/// A two-way set-associative probe shaped like `draw.rs`'s `RawCache::lookup`
/// (the same hash, the same full-record compare), over `records`.
struct Probe {
    tags: Vec<[u64; 2]>,
    raw: Vec<[u64; 4]>,
}

impl Probe {
    fn new(sets: usize) -> Self {
        Self { tags: vec![[0; 2]; sets], raw: vec![[0; 4]; sets * 2] }
    }

    #[inline]
    fn hash(raw: [u64; 4]) -> (usize, u64) {
        const K: u64 = 0x9E37_79B9_7F4A_7C15;
        let h = (raw[0] >> 32).wrapping_mul(K);
        let h = (h.rotate_left(29) ^ raw[1]).wrapping_mul(K);
        let h = (h.rotate_left(29) ^ raw[2]).wrapping_mul(K);
        let h = (h.rotate_left(29) ^ raw[3]).wrapping_mul(K);
        ((h >> 55) as usize, h)
    }

    #[inline]
    fn lookup(&mut self, raw: [u64; 4]) -> bool {
        let (set, h) = Self::hash(raw);
        let base = set * 2;
        // SAFETY: `set` is 9 bits into a 512-set table.
        let tags = unsafe { *self.tags.get_unchecked(set) };
        if tags[0] == h && unsafe { *self.raw.get_unchecked(base) } == raw {
            return true;
        }
        if tags[1] == h && unsafe { *self.raw.get_unchecked(base + 1) } == raw {
            return true;
        }
        false
    }

    #[inline]
    fn insert(&mut self, raw: [u64; 4]) {
        let (set, h) = Self::hash(raw);
        let base = set * 2;
        let tags = &mut self.tags[set];
        let way = if tags[0] == h { 0 } else if tags[1] == h { 1 } else { 1 };
        tags[way] = h;
        self.raw[base + way] = raw;
    }
}

/// The per-draw table walk, the lane hand-off and the intercept, priced with
/// no device.
#[test]
#[ignore = "a benchmark, run by hand"]
fn bench_perdraw_walk() {
    let hz = tsc_hz();
    println!("perdraw walk: tsc {:.3} GHz", hz / 1e9);

    // (1) The 32-byte record read and decode: the full path's first work.
    const N: usize = 4096;
    // The records a table's slots hold, 32 bytes each as the title's heaps
    // lay them out: `N` of them, so the walk reads at a different slot each
    // time.
    let image: Vec<[u64; 4]> = (0..N).map(|i| record(i as u32, 1)).collect();
    let mut kept = 0u64;
    let (m, p, a) = per_call(4096, 16, hz, || {
        let i = (kept as usize) & (N - 1);
        kept += 1;
        let raw = crate::descriptor::read_raw_record(image.as_ptr().wrapping_add(i) as u64, false);
        match crate::descriptor::decode_raw_record(raw) {
            crate::descriptor::DecodedRecord::Staged(_) => {}
            _ => panic!("a synthetic record decodes as a staged view"),
        }
    });
    println!("perdraw walk: record read + decode {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    // (2) The layout's entries: the list a table is built from (cache hit).
    // A layout block: slots at +8, the runs' header at +10, words from +24.
    let words: Vec<u32> = (0..9).map(|k| (k as u32) << 16).collect();
    let mut layout = vec![0u32; 6 + words.len()];
    layout[2] = 9; // count (at +8)
    // hdr at +10: [srv0, srv, uav0, uav, -, cbv]
    let hdr: [u8; 6] = [0, 5, 0, 2, 0, 2];
    // SAFETY: the words of our own vector.
    unsafe { std::ptr::copy_nonoverlapping(hdr.as_ptr(), (layout.as_mut_ptr() as *mut u8).add(10), 6) };
    layout[6..].copy_from_slice(&words);
    let layout_at = layout.as_ptr() as u64;
    let mut out = Vec::with_capacity(16);
    let (m, p, a) = per_call(4096, 16, hz, || {
        out.clear();
        // SAFETY: the layout is live title-shaped data for the call.
        let n = crate::tablefill::entries(crate::tablefill::Described::Transient(layout_at), &mut out).expect("entries");
        assert_eq!(n, 9);
    });
    println!("perdraw walk: layout entries (warm cache) {m:8.1} ns  (p95 {p:8.1}, mean {a:8.1})");

    // (3) The carry run: unchanged entries of a standing list.
    let (carried, changed) = crate::draw::bench_walk::walk(15, 0, 20_000);
    println!("perdraw walk: carry run, 15 unchanged entries {carried:8.1} ns/entry (one build {changed:8.1} ns)");
    let (carried1, changed1) = crate::draw::bench_walk::walk(15, 1, 20_000);
    println!("perdraw walk: carry run, one entry changed {carried1:8.1} ns/entry (one build {changed1:8.1} ns)");

    // (4) The raw record cache probe, warm and cold, shaped as `RawCache`.
    let mut probe = Probe::new(512);
    let (m, p, a) = per_call(4096, 16, hz, || {
        let i = (kept as usize) & (N - 1);
        kept += 1;
        let raw = image[i];
        if !probe.lookup(raw) {
            probe.insert(raw);
        }
    });
    println!("perdraw walk: raw cache probe + insert {m:8.1} ns (p95 {p:8.1}, mean {a:8.1})");

    // (5) The lane hand-off: one publish a call, as `lane::queue` does it.
    let (publish, publish_p95, publish_mean) = crate::lane::bench_publish(hz, 1);
    println!("perdraw walk: lane publish, batch 1 {publish:8.1} ns/call (p95 {publish_p95:8.1}, mean {publish_mean:8.1})");
    for batch in [8usize, 32, 128] {
        let (m, p, a) = crate::lane::bench_publish(hz, batch);
        println!("perdraw walk: lane publish, batch {batch:<3} {m:8.1} ns/call (p95 {p:8.1}, mean {a:8.1})");
    }

    // (6) The intercept: the queue test a list method makes before it queues.
    let side = crate::lane::Side::default();
    let (m, p, a) = per_call(100_000, 16, hz, || {
        std::hint::black_box(crate::lane::queues(std::hint::black_box(&side)));
    });
    println!("perdraw walk: intercept queue test {m:8.1} ns/call (p95 {p:8.1}, mean {a:8.1})");
}

/// The content-keyed permanent descriptor prototype (`crate::bindless`)
/// against a model of what a bind does for the same entry today: the kept
/// view's entry (an atomic key and use, a place read without a lock) and, for
/// a buffer entry, the list's refresh set (a mutex, a hash insert, the copy's
/// `Arc`). The counts are the flight's: 4,500 draws, 15.4 entries a draw,
/// 60% of them textures, a list every 22 draws.
///
/// The before side is a model of the timed shape, not the layer's calls (those
/// need a title's memory and a live host list); the after side is the
/// prototype's own code. The ratio is what the note quotes; the live
/// `bindless:` line gives the real hit share.
#[test]
#[ignore = "a benchmark, run by hand"]
fn bench_perdraw_bindless() {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicU64, AtomicPtr, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};

    let hz = tsc_hz();
    const DRAWS: usize = 4500;
    const ENTRIES: usize = 15; // 69,400 / 4,500
    const KEYS: u64 = 4096;
    const LIST_DRAWS: usize = 22;
    const ROUNDS: usize = 12;

    // The keys a frame's tables name: `KEYS` distinct records, 2% of the
    // entries a new one (the title's fills make new views).
    let bytes = |k: u64| [k, k + 1, k + 2, k + 3];
    let plan: Vec<u64> = (0..ENTRIES)
        .map(|i| (i as u64 * 7 + 3) % KEYS)
        .collect();

    // The kept view's entry, as `stage::Entry` is read at a hit.
    struct EntryLike {
        key: AtomicU64,
        used: AtomicU64,
        view: AtomicPtr<u8>,
    }
    let kept: &'static mut u8 = Box::leak(Box::new(0));
    let entries: Vec<EntryLike> = (0..KEYS)
        .map(|k| EntryLike {
            key: AtomicU64::new(k + 1),
            used: AtomicU64::new(0),
            view: AtomicPtr::new(kept as *mut u8),
        })
        .collect();
    // A staged view's Arc, as `defer_refresh`'s `Step::Refresh` holds one.
    let view: Arc<[u8; 256]> = Arc::new([0; 256]);
    let refreshed: Mutex<HashSet<(usize, usize, usize)>> = Mutex::new(HashSet::new());
    let steps: Mutex<Vec<Arc<[u8; 256]>>> = Mutex::new(Vec::new());
    let mut state = crate::bindless::State::new(1 << 16);
    let mut frame = 0u64;
    let mut sink = 0u64;

    let mut before = Vec::with_capacity(ROUNDS);
    let mut after = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        // ---- today's resolve, modelled ----
        let t0 = tsc();
        for draw in 0..DRAWS {
            if draw % LIST_DRAWS == 0 {
                refreshed.lock().unwrap_or_else(|e| e.into_inner()).clear();
                steps.lock().unwrap_or_else(|e| e.into_inner()).clear();
            }
            for &k in &plan {
                // `stage::take`'s hit: the entry, its key, the place, the use.
                let e = &entries[(k % KEYS) as usize];
                if e.key.load(std::sync::atomic::Ordering::Acquire) == k + 1 {
                    let kept = e.view.load(std::sync::atomic::Ordering::Acquire);
                    if !kept.is_null() {
                        if e.used.load(Relaxed) != frame {
                            e.used.store(frame, Relaxed);
                        }
                        sink = sink.wrapping_add(kept as usize as u64);
                        // 60% textures: nothing else; 40% buffers: the list's
                        // refresh set, once a range a list.
                        if k % 5 < 2 {
                            let mut set = refreshed.lock().unwrap_or_else(|e| e.into_inner());
                            if set.insert((k as usize, 0, 64)) {
                                steps.lock().unwrap_or_else(|e| e.into_inner()).push(view.clone());
                            }
                        }
                        continue;
                    }
                }
                sink = sink.wrapping_add(1);
            }
            frame += 1;
        }
        before.push((tsc() - t0) as f64 * 1e9 / hz / (DRAWS * ENTRIES) as f64);

        // ---- the prototype's keying, its own code ----
        let t0 = tsc();
        for draw in 0..DRAWS {
            if draw % LIST_DRAWS == 0 {
                // A sweep a list, as the 5 s report's is (nothing to free here).
                state.sweep(frame, 1000);
            }
            for &k in &plan {
                let kind = if k % 5 < 2 { crate::bindless::Kind::Unordered } else { crate::bindless::Kind::Shader };
                if let Some(index) = state.note(bytes(k % KEYS), kind, frame) {
                    sink = sink.wrapping_add(u64::from(index));
                }
            }
            frame += 1;
        }
        after.push((tsc() - t0) as f64 * 1e9 / hz / (DRAWS * ENTRIES) as f64);
    }
    let per_draw = |v: &Vec<f64>| {
        let mut v = v.clone();
        v.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
        v[v.len() / 2] * ENTRIES as f64 / 1000.0
    };
    let b = per_draw(&before);
    let a = per_draw(&after);
    println!(
        "perdraw bindless: today's entry resolve (model: kept view + refresh set) {b:7.3} us/draw; the content-keyed \
         prototype (its own map) {a:7.3} us/draw; saved {:.3} us/draw ({:.0}%)",
        b - a,
        100.0 * (b - a) / b
    );
    std::hint::black_box(sink);
}
