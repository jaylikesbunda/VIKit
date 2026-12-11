//! Offline structural benches on the real GPU, for the four candidates of
//! the structural review (drains, async compute overlap, COM reference
//! counting). No title runs and no game code is touched: each bench makes a
//! device, compiles its own tiny shaders and measures GPU work with
//! timestamp queries. They are `#[ignore]`d so CI never runs them; run one
//! at a time in release, e.g.
//!
//! `cargo test -p larp-gpu --lib --release bench_global_drain -- --ignored --exact --nocapture`
//!
//! The numbers are synthetic: they size a mechanism (a full drain's cost,
//! overlap of two queues, a reference pair's cost), not the title's frame.

use windows::Win32::Foundation::{CloseHandle, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::{Interface, PCSTR, s};

fn device() -> &'static ID3D12Device {
    &crate::host::host().expect("a D3D12 host").device
}

fn compile(source: &str, entry: PCSTR, target: PCSTR) -> Vec<u8> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: a source string that outlives the call and empty defines.
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let message = errors.map(|b| unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()))
                .into_owned()
        });
        panic!("shader compilation failed: {e}: {message:?}");
    }
    let code = code.expect("compiled shader");
    // SAFETY: the blob is alive and its bytes are readable.
    unsafe { std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize()) }.to_vec()
}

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

const PS_CHEAP: &str = r#"
float4 main(float4 pos : SV_Position) : SV_Target {
    return float4(frac(pos.xy * 0.001), 0, 1);
}
"#;

const PS_HEAVY: &str = r#"
float4 main(float4 pos : SV_Position) : SV_Target {
    float2 uv = pos.xy * 0.001;
    float acc = 0;
    [loop] for (int k = 0; k < 128; ++k) {
        acc += sin(uv.x * k + uv.y) * cos(uv.y * k - uv.x);
    }
    return float4(acc * 0.001, 0.5, 0.25, 1);
}
"#;

const CS_TINY: &str = r#"
RWByteAddressBuffer outbuf : register(u0);
[numthreads(1,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint v = id.x * 747796405u + 2891336453u;
    [unroll] for (int k = 0; k < 16; ++k) { v = v * 1664525u + 1013904223u; v ^= v >> 13; }
    outbuf.Store(id.x * 4, v);
}
"#;

const CS_MEDIUM: &str = r#"
RWByteAddressBuffer outbuf : register(u0);
[numthreads(64,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint v = id.x * 747796405u + 2891336453u;
    [loop] for (int k = 0; k < 256; ++k) { v = v * 1664525u + 1013904223u; v ^= v >> 13; }
    outbuf.Store(id.x * 4, v);
}
"#;

const CS_BIG: &str = r#"
RWByteAddressBuffer outbuf : register(u0);
[numthreads(1024,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint v = id.x * 747796405u + 2891336453u;
    [loop] for (int k = 0; k < 128; ++k) { v = v * 1664525u + 1013904223u; v ^= v >> 13; }
    outbuf.Store((id.x & 65535u) * 4, v);
}
"#;

fn root_signature(device: &ID3D12Device) -> ID3D12RootSignature {
    let params = [D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    }];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    let mut blob: Option<ID3DBlob> = None;
    // SAFETY: valid description and out pointer.
    unsafe { D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None) }.expect("root signature");
    let blob = blob.expect("root signature blob");
    // SAFETY: blob alive, bytes readable.
    let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()) };
    // SAFETY: a device and a serialized signature.
    unsafe { device.CreateRootSignature(0, bytes) }.expect("root signature object")
}

fn compute_pso(device: &ID3D12Device, root: &ID3D12RootSignature, code: &[u8]) -> ID3D12PipelineState {
    // SAFETY: a live root signature and bytecode; the description borrows both for the call.
    unsafe {
        device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
            .expect("compute pipeline")
    }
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
    // (The windows types' Default is all zero, which is not a valid state.)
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
        FrontFace: D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        },
        BackFace: D3D12_DEPTH_STENCILOP_DESC {
            StencilFailOp: D3D12_STENCIL_OP_KEEP,
            StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
            StencilPassOp: D3D12_STENCIL_OP_KEEP,
            StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        },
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

fn buffer(device: &ID3D12Device, bytes: u64, flags: D3D12_RESOURCE_FLAGS) -> ID3D12Resource {
    buffer_in(device, bytes, flags, D3D12_RESOURCE_STATE_COMMON)
}

fn buffer_in(
    device: &ID3D12Device,
    bytes: u64,
    flags: D3D12_RESOURCE_FLAGS,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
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
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                state,
                None,
                &mut res,
            )
            .expect("buffer")
    };
    res.expect("buffer")
}

fn readback(device: &ID3D12Device, bytes: u64) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
        ..Default::default()
    };
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: plain committed resource creation.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut res,
            )
            .expect("readback")
    };
    res.expect("readback")
}

fn target(device: &ID3D12Device, w: u32, h: u32) -> ID3D12Resource {
    target_in(device, w, h, D3D12_RESOURCE_STATE_COMMON)
}

fn target_in(
    device: &ID3D12Device,
    w: u32,
    h: u32,
    state: D3D12_RESOURCE_STATES,
) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(w),
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let mut res: Option<ID3D12Resource> = None;
    // SAFETY: plain committed resource creation.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                state,
                None,
                &mut res,
            )
            .expect("target")
    };
    res.expect("target")
}

fn rtv(device: &ID3D12Device, res: &ID3D12Resource) -> (ID3D12DescriptorHeap, D3D12_CPU_DESCRIPTOR_HANDLE) {
    // SAFETY: plain descriptor heap and view creation.
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
            .expect("rtv heap");
        let handle = heap.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(res, None, handle);
        (heap, handle)
    }
}

fn direct_queue(device: &ID3D12Device) -> ID3D12CommandQueue {
    // SAFETY: plain queue creation.
    unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }) }
        .expect("direct queue")
}

fn queue_of(device: &ID3D12Device, kind: D3D12_COMMAND_LIST_TYPE) -> ID3D12CommandQueue {
    // SAFETY: plain queue creation.
    unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }) }
        .expect("queue")
}

fn wait_for(queue: &ID3D12CommandQueue, fence: &ID3D12Fence, value: u64) {
    // SAFETY: our queue and fence.
    unsafe {
        queue.Signal(fence, value).expect("signal");
        if fence.GetCompletedValue() < value {
            let event = CreateEventW(None, false, false, None).expect("event");
            fence.SetEventOnCompletion(value, event).expect("completion");
            WaitForSingleObject(event, INFINITE);
            let _ = CloseHandle(event);
        }
    }
    // SAFETY: a plain query of our fence.
    assert_ne!(unsafe { fence.GetCompletedValue() }, u64::MAX, "device removed");
}

/// Timestamp queries of `n` slots and their readback buffer.
struct Stamps {
    heap: ID3D12QueryHeap,
    buf: ID3D12Resource,
    n: usize,
}

impl Stamps {
    fn new(device: &ID3D12Device, n: usize) -> Self {
        let mut heap: Option<ID3D12QueryHeap> = None;
        // SAFETY: plain query heap and readback buffer creation.
        unsafe {
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                        Count: n as u32,
                        NodeMask: 0,
                    },
                    &mut heap,
                )
                .expect("timestamp heap");
        }
        Self { heap: heap.expect("timestamp heap"), buf: readback(device, (n * 8) as u64), n }
    }

    fn stamp(&self, list: &ID3D12GraphicsCommandList, at: usize) {
        // SAFETY: an open list and our heap, `at < n`.
        unsafe { list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, at as u32) };
    }

    fn resolve(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: an open list, our heap and a buffer of exactly n * 8 bytes.
        unsafe {
            list.ResolveQueryData(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, self.n as u32, &self.buf, 0);
        }
    }

    fn read(&self) -> Vec<u64> {
        let mut at: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: the buffer is read back after its queue's fence, mapped for its bytes.
        unsafe {
            self.buf.Map(0, Some(&D3D12_RANGE { Begin: 0, End: self.n * 8 }), Some(&mut at)).expect("map");
            let values = std::slice::from_raw_parts(at.cast::<u64>(), self.n).to_vec();
            self.buf.Unmap(0, None);
            values
        }
    }
}

fn global_barrier(list7: &ID3D12GraphicsCommandList7) {
    let mut g = D3D12_GLOBAL_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_ALL,
        SyncAfter: D3D12_BARRIER_SYNC_ALL,
        AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
        AccessAfter: D3D12_BARRIER_ACCESS_COMMON,
    };
    let groups = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_GLOBAL,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &mut g },
    }];
    // SAFETY: an open list and a group of one live global barrier.
    unsafe { list7.Barrier(&groups) };
}

fn uav_barrier(list7: &ID3D12GraphicsCommandList7, res: &ID3D12Resource) {
    let mut b = D3D12_BUFFER_BARRIER {
        SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
        SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
        AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        // SAFETY: a borrowed pointer the barrier never releases.
        pResource: unsafe { std::mem::transmute_copy(res) },
        Offset: 0,
        Size: u64::MAX,
    };
    let groups = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_BUFFER,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: &mut b },
    }];
    // SAFETY: an open list and a group of one live buffer barrier.
    unsafe { list7.Barrier(&groups) };
}

fn texture_barrier(
    list7: &ID3D12GraphicsCommandList7,
    res: &ID3D12Resource,
    sync: [D3D12_BARRIER_SYNC; 2],
    access: [D3D12_BARRIER_ACCESS; 2],
    layout: [D3D12_BARRIER_LAYOUT; 2],
) {
    let mut b = D3D12_TEXTURE_BARRIER {
        SyncBefore: sync[0],
        SyncAfter: sync[1],
        AccessBefore: access[0],
        AccessAfter: access[1],
        LayoutBefore: layout[0],
        LayoutAfter: layout[1],
        // SAFETY: a borrowed pointer the barrier never releases.
        pResource: unsafe { std::mem::transmute_copy(res) },
        Subresources: D3D12_BARRIER_SUBRESOURCE_RANGE {
            IndexOrFirstMipLevel: 0,
            NumMipLevels: 0,
            FirstArraySlice: 0,
            NumArraySlices: 0,
            FirstPlane: 0,
            NumPlanes: 0,
        },
        Flags: D3D12_TEXTURE_BARRIER_FLAG_NONE,
    };
    let groups = [D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_TEXTURE,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: &mut b },
    }];
    // SAFETY: an open list and a group of one live texture barrier.
    unsafe { list7.Barrier(&groups) };
}

/// (median, p95) of `values`, in the values' unit.
/// The debug layer's stored messages, if it is on (`LARP_D3D12_DEBUG`).
fn d3d_messages(device: &ID3D12Device) {
    let Ok(queue) = device.cast::<ID3D12InfoQueue>() else { return };
    // SAFETY: plain queries of the info queue.
    unsafe {
        for i in 0..queue.GetNumStoredMessages() {
            let mut size = 0;
            if queue.GetMessage(i, None, &mut size).is_err() || size == 0 {
                continue;
            }
            let mut buffer = vec![0u64; size.div_ceil(8)];
            let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
            if queue.GetMessage(i, Some(message), &mut size).is_ok() {
                let message = &*message;
                let text = std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength);
                eprintln!("D3D12 severity {}: {}", message.Severity.0, String::from_utf8_lossy(text));
            }
        }
    }
}

fn close(list: &ID3D12GraphicsCommandList, device: &ID3D12Device) {
    if let Err(e) = unsafe { list.Close() } {
        d3d_messages(device);
        panic!("close: {e}");
    }
}

fn stats(mut values: Vec<f64>) -> (f64, f64) {
    assert!(!values.is_empty());
    values.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
    let median = values[values.len() / 2];
    let p95 = values[(values.len() * 95 / 100).min(values.len() - 1)];
    (median, p95)
}

/// What follows each command of a timed section.
#[derive(Clone, Copy)]
enum After {
    /// A full SYNC_ALL / ACCESS_COMMON global barrier every `n` commands.
    Global(u32),
    /// A buffer UAV barrier (compute to compute) after each dispatch.
    Targeted,
    /// Nothing.
    None,
}

/// The real-GPU drain bench: one frame's shape of dispatches and draws,
/// with a global drain after every command (and every 4, 16 and 64), with
/// targeted UAV barriers, and with none. 200 iterations a variant after 3
/// warm-up; median and p95 of each section.
#[test]
#[ignore = "needs a D3D12 device"]
fn bench_global_drain() {
    const FRAME_DISPATCHES: [u32; 12] = [69, 2, 2, 7, 6, 1, 3, 1, 2, 8, 28, 530];
    const DRAWS: usize = 6200;
    const DISPATCHES: usize = 2100;
    const BATCH: usize = 10;
    const BATCHES: usize = 20;
    const WARM: usize = 3;

    let device = device();
    let root = root_signature(device);
    let cs = compile(CS_TINY, s!("main"), s!("cs_5_0"));
    let vs = compile(VS, s!("main"), s!("vs_5_0"));
    let ps = compile(PS_CHEAP, s!("main"), s!("ps_5_0"));
    let cso = compute_pso(device, &root, &cs);
    let gso = graphics_pso(device, &root, &vs, &ps);
    let uav = buffer(device, 1 << 20, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    let rt = target(device, 64, 64);
    let (_rtv_heap, rtv) = rtv(device, &rt);
    let queue = direct_queue(device);
    let hz = {
        // SAFETY: a plain query of our queue.
        let hz = unsafe { queue.GetTimestampFrequency() }.expect("timestamp frequency");
        hz as f64 / 1000.0 // ticks a ms
    };
    let allocator: ID3D12CommandAllocator =
        // SAFETY: plain allocator creation.
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.expect("allocator");
    let list: ID3D12GraphicsCommandList =
        // SAFETY: plain list creation.
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None) }.expect("list");
    let list7 = list.cast::<ID3D12GraphicsCommandList7>().expect("list 7");
    let stamps = Stamps::new(device, BATCH * 3);
    let fence: ID3D12Fence =
        // SAFETY: plain fence creation.
        unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("fence");
    let viewport = D3D12_VIEWPORT { Width: 64.0, Height: 64.0, MaxDepth: 1.0, ..Default::default() };
    let scissor = RECT { left: 0, top: 0, right: 64, bottom: 64 };

    // The resources' layouts, once, outside the timed sections.
    // SAFETY: an open list; the wait below is before anything reads it.
    unsafe {
        texture_barrier(
            &list7,
            &rt,
            [D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_SYNC_RENDER_TARGET],
            [D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_ACCESS_RENDER_TARGET],
            [D3D12_BARRIER_LAYOUT_COMMON, D3D12_BARRIER_LAYOUT_RENDER_TARGET],
        );
        let mut b = D3D12_BUFFER_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_ALL,
            SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            AccessBefore: D3D12_BARRIER_ACCESS_COMMON,
            AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            pResource: std::mem::transmute_copy(&uav),
            Offset: 0,
            Size: u64::MAX,
        };
        let groups = [D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_BUFFER,
            NumBarriers: 1,
            Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: &mut b },
        }];
        list7.Barrier(&groups);
        close(&list, device);
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().expect("cast"))]);
        wait_for(&queue, &fence, 1);
    }
    let mut value = 1u64;

    let variants: [(&str, After); 6] = [
        ("global 1", After::Global(1)),
        ("global 4", After::Global(4)),
        ("global 16", After::Global(16)),
        ("global 64", After::Global(64)),
        ("targeted", After::Targeted),
        ("none", After::None),
    ];
    println!("drain bench: {DISPATCHES} dispatches + {DRAWS} draws a frame-shape, {BATCHES}x{BATCH} iterations after {WARM} warm-up");
    for (name, after) in variants {
        let mut dispatch_ms = Vec::new();
        let mut draw_ms = Vec::new();
        for batch in 0..(BATCHES + WARM) {
            // SAFETY: one list at a time; the allocator is reused only after its list's fence.
            unsafe {
                allocator.Reset().expect("allocator reset");
                list.Reset(&allocator, None).expect("list reset");
                let mut d = 0usize;
                for i in 0..BATCH {
                    stamps.stamp(&list, i * 3);
                    list.SetComputeRootSignature(&root);
                    list.SetPipelineState(&cso);
                    list.SetComputeRootUnorderedAccessView(0, uav.GetGPUVirtualAddress());
                    for _ in 0..DISPATCHES {
                        let groups = FRAME_DISPATCHES[d % FRAME_DISPATCHES.len()];
                        list.Dispatch(groups, 1, 1);
                        d += 1;
                        match after {
                            After::Global(n) if d % n as usize == 0 => global_barrier(&list7),
                            After::Targeted => uav_barrier(&list7, &uav),
                            _ => {}
                        }
                    }
                    stamps.stamp(&list, i * 3 + 1);
                    list.OMSetRenderTargets(1, Some(&rtv), false, None);
                    list.RSSetViewports(&[viewport]);
                    list.RSSetScissorRects(&[scissor]);
                    list.SetGraphicsRootSignature(&root);
                    list.SetPipelineState(&gso);
                    list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    for j in 0..DRAWS {
                        list.DrawInstanced(3, 1, 0, 0);
                        match after {
                            After::Global(n) if (j + 1) % n as usize == 0 => global_barrier(&list7),
                            _ => {}
                        }
                    }
                    stamps.stamp(&list, i * 3 + 2);
                }
                stamps.resolve(&list);
                close(&list, device);
                queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().expect("cast"))]);
                value += 1;
                wait_for(&queue, &fence, value);
                let t = stamps.read();
                if batch < WARM {
                    continue;
                }
                for i in 0..BATCH {
                    let (a, b, c) = (t[i * 3], t[i * 3 + 1], t[i * 3 + 2]);
                    dispatch_ms.push((b - a) as f64 / hz);
                    draw_ms.push((c - b) as f64 / hz);
                }
            }
        }
        let (dm, dp) = stats(dispatch_ms);
        let (rm, rp) = stats(draw_ms);
        println!("{name:>10}: dispatch section median {dm:.3} ms p95 {dp:.3}; draw section median {rm:.3} ms p95 {rp:.3}");
    }
    // Baseline for the per-drain cost: the none variant's sections are the
    // first two numbers above; the cost of one drain is (variant - none) /
    // the barriers it took, given in the note.
    let _ = (viewport, scissor);
}

/// The real-GPU async overlap bench: ~10 ms of pixel-bound draws against
/// 3-6 ms of compute, in series on one direct queue, on a compute queue, and
/// on a second direct queue.
#[test]
#[ignore = "needs a D3D12 device"]
fn bench_async_overlap() {
    const RUNS: usize = 60;
    const WARM: usize = 5;

    let device = device();
    let root = root_signature(device);
    let vs = compile(VS, s!("main"), s!("vs_5_0"));
    let ps_heavy = compile(PS_HEAVY, s!("main"), s!("ps_5_0"));
    let cs_many = compile(CS_MEDIUM, s!("main"), s!("cs_5_0"));
    let cs_big = compile(CS_BIG, s!("main"), s!("cs_5_0"));
    let gso = graphics_pso(device, &root, &vs, &ps_heavy);
    let pso_many = compute_pso(device, &root, &cs_many);
    let pso_big = compute_pso(device, &root, &cs_big);
    let rt = target_in(device, 1280, 720, D3D12_RESOURCE_STATE_RENDER_TARGET);
    let (_rtv_heap, rtv) = rtv(device, &rt);
    let uav = buffer_in(
        device,
        1 << 20,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    );
    let direct = direct_queue(device);
    let direct2 = direct_queue(device);
    let compute = queue_of(device, D3D12_COMMAND_LIST_TYPE_COMPUTE);
    let hz = {
        // SAFETY: a plain query of the queue.
        let hz = unsafe { direct.GetTimestampFrequency() }.expect("timestamp frequency");
        hz as f64 / 1000.0
    };
    let allocator: ID3D12CommandAllocator =
        // SAFETY: plain allocator creation.
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.expect("allocator");
    let compute_allocator: ID3D12CommandAllocator =
        // SAFETY: plain allocator creation.
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE) }.expect("allocator");
    let list: ID3D12GraphicsCommandList =
        // SAFETY: plain list creation.
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None) }.expect("list");
    let compute_list: ID3D12GraphicsCommandList =
        // SAFETY: plain list creation.
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &compute_allocator, None) }.expect("list");
    let allocator2: ID3D12CommandAllocator =
        // SAFETY: plain allocator creation.
        unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }.expect("allocator");
    let list2: ID3D12GraphicsCommandList =
        // SAFETY: plain list creation.
        unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator2, None) }.expect("list");
    // A list is open from creation; close them so their allocators can be
    // reset before the first recording.
    close(&list, device);
    close(&compute_list, device);
    close(&list2, device);
    let gfx_stamps = Stamps::new(device, 2);
    let cmp_stamps = Stamps::new(device, 2);
    let fence: ID3D12Fence =
        // SAFETY: plain fence creation.
        unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("fence");
    let fence2: ID3D12Fence =
        // SAFETY: plain fence creation.
        unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.expect("fence");
    let viewport = D3D12_VIEWPORT { Width: 1280.0, Height: 720.0, MaxDepth: 1.0, ..Default::default() };
    let scissor = RECT { left: 0, top: 0, right: 1280, bottom: 720 };

    // One draw of the heavy pixel shader, timed, to scale the graphics part.
    let mut value = 0u64;
    let one_draw_ms = {
        // SAFETY: one list at a time, waited for before its resources are reused.
        unsafe {
            allocator.Reset().expect("reset");
            list.Reset(&allocator, None).expect("reset");
            gfx_stamps.stamp(&list, 0);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.RSSetViewports(&[viewport]);
            list.RSSetScissorRects(&[scissor]);
            list.SetGraphicsRootSignature(&root);
            list.SetPipelineState(&gso);
            list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            list.DrawInstanced(3, 1, 0, 0);
            gfx_stamps.stamp(&list, 1);
            gfx_stamps.resolve(&list);
            close(&list, device);
            direct.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().expect("cast"))]);
            value += 1;
            wait_for(&direct, &fence, value);
            let t = gfx_stamps.read();
            (t[1] - t[0]) as f64 / hz
        }
    };
    let draws = ((10.0 / one_draw_ms).round() as usize).max(1);
    println!("async bench: {draws} heavy full-screen draws (~{one_draw_ms:.3} ms each)");

    let shapes: [(&str, bool); 2] = [("many tiny", false), ("few large", true)];
    for (shape, large) in shapes {
        let mut serial = Vec::new();
        let mut concurrent_compute = Vec::new();
        let mut concurrent_direct = Vec::new();
        let mut gfx_only = Vec::new();
        let mut cmp_only = Vec::new();
        let record_gfx = |list: &ID3D12GraphicsCommandList, stamps: &Stamps| {
            // SAFETY: an open list and our resources.
            unsafe {
                stamps.stamp(list, 0);
                list.OMSetRenderTargets(1, Some(&rtv), false, None);
                list.RSSetViewports(&[viewport]);
                list.RSSetScissorRects(&[scissor]);
                list.SetGraphicsRootSignature(&root);
                list.SetPipelineState(&gso);
                list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                for _ in 0..draws {
                    list.DrawInstanced(3, 1, 0, 0);
                }
                stamps.stamp(list, 1);
            }
        };
        let record_cmp = |list: &ID3D12GraphicsCommandList, stamps: &Stamps, count: usize| {
            // SAFETY: an open list and our resources.
            unsafe {
                stamps.stamp(list, 0);
                list.SetComputeRootSignature(&root);
                list.SetPipelineState(if large { &pso_big } else { &pso_many });
                list.SetComputeRootUnorderedAccessView(0, uav.GetGPUVirtualAddress());
                for _ in 0..count {
                    if large {
                        list.Dispatch(4, 1, 1);
                    } else {
                        list.Dispatch(8, 1, 1);
                    }
                }
                stamps.stamp(list, 1);
            }
        };
        // A sizing pass of the shape itself: a short burst runs at idle
        // clocks, so a probe of a few dispatches overestimates; this run is
        // long enough to size the shape to about 4 ms.
        let mut count = 4000usize;
        // SAFETY: one list at a time, waited for.
        unsafe {
            allocator.Reset().expect("reset");
            list.Reset(&allocator, None).expect("reset");
            record_cmp(&list, &gfx_stamps, count);
            gfx_stamps.resolve(&list);
            close(&list, device);
            direct.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().expect("cast"))]);
            value += 1;
            wait_for(&direct, &fence, value);
            let t = gfx_stamps.read();
            let ms = ((t[1] - t[0]) as f64 / hz).max(0.01);
            count = ((count as f64 * 4.0 / ms).round() as usize).max(1);
        }
        for run in 0..(RUNS + WARM) {
            // (a) both in series on one direct queue.
            // SAFETY: one list at a time on each queue, waited for.
            unsafe {
                allocator.Reset().expect("reset");
                list.Reset(&allocator, None).expect("reset");
                record_gfx(&list, &gfx_stamps);
                record_cmp(&list, &cmp_stamps, count);
                gfx_stamps.resolve(&list);
                cmp_stamps.resolve(&list);
                close(&list, device);
                let at = std::time::Instant::now();
                direct.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().expect("cast"))]);
                value += 1;
                wait_for(&direct, &fence, value);
                let wall = at.elapsed().as_secs_f64() * 1e3;
                let t = gfx_stamps.read();
                let u = cmp_stamps.read();
                let g = (t[1] - t[0]) as f64 / hz;
                let c = (u[1] - u[0]) as f64 / hz;
                if run >= WARM {
                    serial.push(wall);
                    gfx_only.push(g);
                    cmp_only.push(c);
                }
            }
            // (b) and (c): both lists at once on two queues, one fence join.
            // A list's type must suit its queue: the compute list goes to the
            // compute queue, the second direct list to the second direct queue.
            for (which, second, cmp_list, cmp_alloc) in [
                ("compute queue", &compute, &compute_list, &compute_allocator),
                ("second direct", &direct2, &list2, &allocator2),
            ] {
                // SAFETY: two lists on two queues, each waited for.
                unsafe {
                    allocator.Reset().expect("reset");
                    cmp_alloc.Reset().expect("reset");
                    list.Reset(&allocator, None).expect("reset");
                    cmp_list.Reset(cmp_alloc, None).expect("reset");
                    record_gfx(&list, &gfx_stamps);
                    record_cmp(cmp_list, &cmp_stamps, count);
                    gfx_stamps.resolve(&list);
                    cmp_stamps.resolve(cmp_list);
                    close(&list, device);
                    close(cmp_list, device);
                    let at = std::time::Instant::now();
                    direct.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().expect("cast"))]);
                    second.ExecuteCommandLists(&[Some(cmp_list.cast::<ID3D12CommandList>().expect("cast"))]);
                    value += 1;
                    wait_for(&direct, &fence, value);
                    wait_for(second, &fence2, value);
                    let wall = at.elapsed().as_secs_f64() * 1e3;
                    let t = gfx_stamps.read();
                    let c = cmp_stamps.read();
                    if run >= WARM {
                        let g = (t[1] - t[0]) as f64 / hz;
                        let k = (c[1] - c[0]) as f64 / hz;
                        let overlap = (g + k - wall) / g.min(k);
                        // Both queues' timestamps on one GPU's clock: the span
                        // both lists covered, whatever the CPU's submit cost.
                        let span = (t[1].max(c[1]) - t[0].min(c[0])) as f64 / hz;
                        let overlap_gpu = (g + k - span) / g.min(k);
                        if which == "compute queue" {
                            concurrent_compute.push((wall, g, k, overlap, overlap_gpu));
                        } else {
                            concurrent_direct.push((wall, g, k, overlap, overlap_gpu));
                        }
                    }
                }
            }
        }
        let (sm, sp) = stats(serial.clone());
        let (gm, _) = stats(gfx_only.clone());
        let (cm, _) = stats(cmp_only.clone());
        let summarize = |v: &[(f64, f64, f64, f64, f64)]| {
            let walls = v.iter().map(|x| x.0).collect();
            let overlaps = v.iter().map(|x| x.3).collect();
            let gpu = v.iter().map(|x| x.4).collect();
            let (w, _) = stats(walls);
            let (o, op) = stats(overlaps);
            let (og, _) = stats(gpu);
            (w, o, op, og)
        };
        let (cw, co, cop, cog) = summarize(&concurrent_compute);
        let (dw, do_, dop, dog) = summarize(&concurrent_direct);
        println!(
            "{shape:>10} ({count} dispatches): gfx {gm:.3} ms, compute {cm:.3} ms; serial wall {sm:.3} (p95 {sp:.3}) ms | compute queue wall {cw:.3} ms, overlap wall {co:.2} (p95 {cop:.2}) gpu {cog:.2} | second direct wall {dw:.3} ms, overlap wall {do_:.2} (p95 {dop:.2}) gpu {dog:.2}"
        );
    }
}

/// The real-GPU COM reference bench: AddRef + Release on one resource,
/// uncontended and contended by 2-4 threads.
#[test]
#[ignore = "needs a D3D12 device"]
fn bench_com_refcount() {
    const PAIRS: usize = 4_000_000;

    let device = device();
    let res = buffer(device, 256, D3D12_RESOURCE_FLAG_NONE);
    let at = std::time::Instant::now();
    for _ in 0..PAIRS {
        let held = res.clone();
        drop(held);
    }
    let ns = at.elapsed().as_nanos() as f64 / PAIRS as f64;
    println!("com refcount: uncontended AddRef+Release {ns:.2} ns/pair over {PAIRS}");

    for threads in [2usize, 3, 4] {
        let each = PAIRS / threads;
        let at = std::time::Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let res = &res;
                scope.spawn(move || {
                    for _ in 0..each {
                        let held = res.clone();
                        drop(held);
                    }
                });
            }
        });
        let total = each * threads;
        let ns = at.elapsed().as_nanos() as f64 / total as f64;
        println!("com refcount: {threads} threads on one resource {ns:.2} ns/pair over {total}");
    }
}
