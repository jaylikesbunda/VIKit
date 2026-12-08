use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{Interface, PCSTR, s};

use crate::host::{CopyRef, Host};
use crate::staging::{Piece, Staging};

fn parse_scatter_env(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "on"))
}

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| parse_scatter_env(std::env::var("LARP_HEAPFEED_SCATTER").ok().as_deref()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    source: usize,
    src: u64,
    dst: u64,
    len: u64,
}

struct Group {
    source: usize,
    entries: Vec<[u32; 4]>,
    dwords: u32,
}

struct Plan {
    groups: Vec<Group>,
    edges: Vec<Span>,
}

fn plan(spans: &[Span]) -> Option<Plan> {
    let mut groups: Vec<Group> = Vec::new();
    let mut positions = HashMap::new();
    let mut edges = Vec::new();
    for &span in spans {
        if span.len == 0 {
            continue;
        }
        if span.src % 4 != span.dst % 4 {
            edges.push(span);
            continue;
        }
        let head = ((4 - span.src % 4) % 4).min(span.len);
        if head != 0 {
            edges.push(Span { len: head, ..span });
        }
        let src = span.src.checked_add(head)?;
        let dst = span.dst.checked_add(head)?;
        let body = (span.len - head) & !3;
        let tail = span.len - head - body;
        if body != 0 {
            let src_end = src.checked_add(body)?;
            let dst_end = dst.checked_add(body)?;
            if src_end <= u64::from(u32::MAX) && dst_end <= u64::from(u32::MAX) {
                let at = *positions.entry(span.source).or_insert_with(|| {
                    groups.push(Group { source: span.source, entries: Vec::new(), dwords: 0 });
                    groups.len() - 1
                });
                let group = &mut groups[at];
                let count = u32::try_from(body / 4).ok()?;
                group.dwords = group.dwords.checked_add(count)?;
                group.entries.push([src as u32, dst as u32, count, group.dwords]);
            } else {
                edges.push(Span { source: span.source, src, dst, len: body });
            }
        }
        if tail != 0 {
            edges.push(Span {
                source: span.source,
                src: src.checked_add(body)?,
                dst: dst.checked_add(body)?,
                len: tail,
            });
        }
    }
    Some(Plan { groups, edges })
}

struct Pass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

fn pass(host: &Host) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let made = || -> windows::core::Result<Pass> {
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            let result = unsafe {
                D3DCompile(
                    SHADER.as_ptr().cast(),
                    SHADER.len(),
                    PCSTR::null(),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_0"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            if let Err(e) = result {
                if let Some(errors) = errors {
                    let bytes = unsafe {
                        std::slice::from_raw_parts(errors.GetBufferPointer().cast::<u8>(), errors.GetBufferSize())
                    };
                    tracing::warn!(errors = %String::from_utf8_lossy(bytes), "heapfeed scatter: shader compilation failed");
                }
                return Err(e);
            }
            let code = code.ok_or_else(|| {
                windows::core::Error::new(windows::core::HRESULT(0x80004005u32 as i32), "no shader bytecode")
            })?;
            let params = [
                crate::host::root_param_constants(0, 3),
                crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
                crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
                crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            ];
            let root = crate::host::root_signature_from_params(&host.device, &params)?;
            let bytes = unsafe { std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize()) };
            let pipeline = unsafe {
                host.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                    ..Default::default()
                })?
            };
            Ok(Pass { root, pipeline })
        };
        match made() {
            Ok(pass) => Some(pass),
            Err(e) => {
                tracing::warn!(error = %e, "heapfeed scatter: unavailable; using the copy queue");
                None
            }
        }
    })
    .as_ref()
}

fn table_made(_: bool, _: u64) {}
static TABLES: Mutex<Staging> = Mutex::new(Staging::new("heapfeed scatter tables", table_made));

fn table(len: u64, number: u64) -> Option<Piece> {
    let mut made = None;
    loop {
        let mut tables = TABLES.lock().unwrap_or_else(|e| e.into_inner());
        match tables.cut_from(len, &mut made) {
            Ok(piece) => {
                tables.taken(piece.arena, number);
                return Some(piece);
            }
            Err(want) => {
                drop(tables);
                made = Some(want.make()?);
            }
        }
    }
}

fn buffer_barrier(
    list: &ID3D12GraphicsCommandList7,
    buffer: &ID3D12Resource,
    sync_before: D3D12_BARRIER_SYNC,
    sync_after: D3D12_BARRIER_SYNC,
    access_before: D3D12_BARRIER_ACCESS,
    access_after: D3D12_BARRIER_ACCESS,
) {
    let mut barrier = D3D12_BUFFER_BARRIER {
        SyncBefore: sync_before,
        SyncAfter: sync_after,
        AccessBefore: access_before,
        AccessAfter: access_after,
        pResource: std::mem::ManuallyDrop::new(Some(buffer.clone())),
        Offset: 0,
        Size: u64::MAX,
    };
    let group = D3D12_BARRIER_GROUP {
        Type: D3D12_BARRIER_TYPE_BUFFER,
        NumBarriers: 1,
        Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: &barrier },
    };
    unsafe {
        list.Barrier(&[group]);
        std::mem::ManuallyDrop::drop(&mut barrier.pResource);
    }
}

fn order_write(
    list: &ID3D12GraphicsCommandList7,
    buffer: &ID3D12Resource,
    before: Option<(D3D12_BARRIER_SYNC, D3D12_BARRIER_ACCESS)>,
    sync_after: D3D12_BARRIER_SYNC,
    access_after: D3D12_BARRIER_ACCESS,
) {
    if let Some((sync, access)) = before {
        buffer_barrier(list, buffer, sync, sync_after, access, access_after);
    } else {
        buffer_barrier(list, buffer, scatter_sync(), sync_after,
            D3D12_BARRIER_ACCESS_COMMON, access_after);
    }
}

fn scatter_sync() -> D3D12_BARRIER_SYNC {
    D3D12_BARRIER_SYNC_ALL_SHADING
        | D3D12_BARRIER_SYNC_VERTEX_SHADING
        | D3D12_BARRIER_SYNC_INDEX_INPUT
        | D3D12_BARRIER_SYNC_EXECUTE_INDIRECT
        | D3D12_BARRIER_SYNC_COPY
}

pub(crate) fn record(
    host: &Host,
    number: u64,
    list: &ID3D12GraphicsCommandList,
    buffer: &ID3D12Resource,
    pieces: &[CopyRef<'_>],
) -> bool {
    let Some(pass) = pass(host) else { return false };
    let Ok(list7) = list.cast::<ID3D12GraphicsCommandList7>() else { return false };
    let spans: Vec<_> = pieces
        .iter()
        .map(|p| Span { source: p.from.as_raw() as usize, src: p.offset, dst: p.at, len: p.len })
        .collect();
    let Some(plan) = plan(&spans) else { return false };
    let sources: HashMap<usize, &ID3D12Resource> = pieces.iter().map(|p| (p.from.as_raw() as usize, p.from)).collect();
    let entry_count: usize = plan.groups.iter().map(|g| g.entries.len()).sum();
    if entry_count > u32::MAX as usize / 16 {
        return false;
    }
    let table = if entry_count == 0 { None } else { table((entry_count as u64) * 16, number) };
    if entry_count != 0 && table.is_none() {
        return false;
    }
    let mut at = 0usize;
    if let Some(table) = &table {
        for group in &plan.groups {
            let bytes = group.entries.len() * 16;
            unsafe {
                std::ptr::copy_nonoverlapping(group.entries.as_ptr().cast::<u8>(), table.data.add(at), bytes);
            }
            at += bytes;
        }
        #[cfg(target_arch = "x86_64")]
        unsafe {
            std::arch::x86_64::_mm_sfence();
        }
    }
    let mut last = None;
    unsafe {
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pipeline);
        list.SetComputeRootUnorderedAccessView(3, buffer.GetGPUVirtualAddress());
        at = 0;
        for group in &plan.groups {
            let Some(source) = sources.get(&group.source) else { return false };
            let Some(table) = &table else { return false };
            order_write(&list7, buffer, last, D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_ACCESS_UNORDERED_ACCESS);
            let groups = u64::from(group.dwords).div_ceil(64).min(65_535) as u32;
            let constants = [group.entries.len() as u32, group.dwords, groups * 64];
            list.SetComputeRoot32BitConstants(0, 3, constants.as_ptr().cast(), 0);
            list.SetComputeRootShaderResourceView(1, source.GetGPUVirtualAddress());
            list.SetComputeRootShaderResourceView(2, table.buffer.GetGPUVirtualAddress() + table.offset + at as u64);
            list.Dispatch(groups, 1, 1);
            last = Some((D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_ACCESS_UNORDERED_ACCESS));
            at += group.entries.len() * 16;
        }
        for edge in &plan.edges {
            let Some(source) = sources.get(&edge.source) else { return false };
            order_write(&list7, buffer, last, D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_ACCESS_COPY_DEST);
            list.CopyBufferRegion(buffer, edge.dst, *source, edge.src, edge.len);
            last = Some((D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_ACCESS_COPY_DEST));
        }
        if let Some(before) = last {
            buffer_barrier(&list7, buffer, before.0, scatter_sync(), before.1, D3D12_BARRIER_ACCESS_COMMON);
        }
    }
    if let Some(table) = table
        && table.arena.is_none()
    {
        crate::host::retire(table.buffer);
    }
    last.is_some()
}

const SHADER: &str = r"
cbuffer C : register(b0) { uint count; uint total; uint stride; };
ByteAddressBuffer src : register(t0);
ByteAddressBuffer pieces : register(t1);
RWByteAddressBuffer dst : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    while (i < total) {
        uint lo = 0u, hi = count;
        while (lo < hi) {
            uint mid = lo + ((hi - lo) >> 1);
            if (i < pieces.Load(16u * mid + 12u)) hi = mid;
            else lo = mid + 1u;
        }
        uint4 p = pieces.Load4(16u * lo);
        uint offset = 4u * (i - (p.w - p.z));
        dst.Store(p.y + offset, src.Load(p.x + offset));
        if (i > 0xffffffffu - stride) break;
        i += stride;
    }
}
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_defaults_off_and_accepts_on() {
        assert!(!parse_scatter_env(None));
        assert!(parse_scatter_env(Some("1")));
        assert!(parse_scatter_env(Some(" on ")));
        assert!(!parse_scatter_env(Some(" 0 ")));
        assert!(!parse_scatter_env(Some("off")));
        assert!(!parse_scatter_env(Some("unexpected")));
    }

    #[test]
    fn aligned_and_unaligned_pieces_reconstruct_exact_bytes() {
        let sources = [
            (0..80).map(|i| i as u8).collect::<Vec<_>>(),
            (0..80).map(|i| 255 - i as u8).collect::<Vec<_>>(),
        ];
        let spans = [
            Span { source: 0, src: 1, dst: 1, len: 13 },
            Span { source: 0, src: 16, dst: 16, len: 8 },
            Span { source: 1, src: 2, dst: 25, len: 7 },
            Span { source: 1, src: 32, dst: 36, len: 15 },
            Span { source: 1, src: 60, dst: 60, len: 1 },
        ];
        let plan = plan(&spans).unwrap();
        assert_eq!(plan.groups.len(), 2);
        assert_eq!(plan.groups[0].entries, vec![[4, 4, 2, 2], [16, 16, 2, 4]]);
        assert_eq!(plan.groups[1].entries, vec![[32, 36, 3, 3]]);
        let mut expected = [0u8; 80];
        let mut actual = [0u8; 80];
        for span in &spans {
            expected[span.dst as usize..(span.dst + span.len) as usize]
                .copy_from_slice(&sources[span.source][span.src as usize..(span.src + span.len) as usize]);
        }
        for group in &plan.groups {
            for &[src, dst, count, _] in &group.entries {
                let len = count as usize * 4;
                actual[dst as usize..dst as usize + len]
                    .copy_from_slice(&sources[group.source][src as usize..src as usize + len]);
            }
        }
        for edge in &plan.edges {
            actual[edge.dst as usize..(edge.dst + edge.len) as usize]
                .copy_from_slice(&sources[edge.source][edge.src as usize..(edge.src + edge.len) as usize]);
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn offsets_outside_shader_address_range_use_copy_edges() {
        let span = Span { source: 0, src: u64::from(u32::MAX) + 1, dst: 0, len: 8 };
        let plan = plan(&[span]).unwrap();
        assert!(plan.groups.is_empty());
        assert_eq!(plan.edges, vec![span]);
    }

    #[test]
    fn scatter_shader_compiles() {
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        let result = unsafe {
            D3DCompile(
                SHADER.as_ptr().cast(),
                SHADER.len(),
                PCSTR::null(),
                None,
                None,
                s!("main"),
                s!("cs_5_0"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        let message = errors.map(|e| unsafe {
            String::from_utf8_lossy(std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize())).into_owned()
        });
        assert!(result.is_ok() && code.is_some(), "shader compilation failed: {message:?}");
    }

    #[test]
    #[ignore = "requires a D3D12 device with enhanced barriers"]
    fn gpu_scatter_reconstructs_bytes() {
        use crate::hostmem::Pool;

        let host = crate::host::host().expect("D3D12 host");
        let (a, a_data) = host.upload_buffer(Pool::FedHeap, 80).unwrap();
        let (b, b_data) = host.upload_buffer(Pool::FedHeap, 80).unwrap();
        let (dest, heap) = host.uav_buffer_in_heap(Pool::FedHeap, 65_536).unwrap();
        let alias = host.uav_buffer_from(&heap, 0, 65_536).unwrap();
        let readback = host.read_back_buffer(Pool::FedHeap, 80).unwrap();
        let sources = [
            (0..80).map(|i| i as u8).collect::<Vec<_>>(),
            (0..80).map(|i| 255 - i as u8).collect::<Vec<_>>(),
        ];
        unsafe {
            std::ptr::copy_nonoverlapping(sources[0].as_ptr(), a_data, 80);
            std::ptr::copy_nonoverlapping(sources[1].as_ptr(), b_data, 80);
            #[cfg(target_arch = "x86_64")]
            std::arch::x86_64::_mm_sfence();
        }
        let spans = [
            Span { source: 0, src: 1, dst: 1, len: 13 },
            Span { source: 0, src: 16, dst: 16, len: 8 },
            Span { source: 1, src: 2, dst: 25, len: 7 },
            Span { source: 1, src: 32, dst: 36, len: 15 },
            Span { source: 1, src: 60, dst: 60, len: 1 },
        ];
        let pieces: Vec<_> = spans.iter().map(|p| CopyRef {
            from: if p.source == 0 { &a } else { &b },
            offset: p.src,
            at: p.dst,
            len: p.len,
        }).collect();
        let mut expected = [0u8; 80];
        for p in spans {
            expected[p.dst as usize..(p.dst + p.len) as usize]
                .copy_from_slice(&sources[p.source][p.src as usize..(p.src + p.len) as usize]);
        }
        unsafe {
            if let Ok(messages) = host.device.cast::<ID3D12InfoQueue>() {
                messages.ClearStoredMessages();
            }
            let queue: ID3D12CommandQueue = host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            }).unwrap();
            let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList = host.device.CreateCommandList(
                0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None,
            ).unwrap();
            assert!(record(host, 1, &list, &dest, &pieces));
            let list7 = list.cast::<ID3D12GraphicsCommandList7>().unwrap();
            buffer_barrier(&list7, &alias, D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_SYNC_COPY,
                D3D12_BARRIER_ACCESS_COMMON, D3D12_BARRIER_ACCESS_COPY_SOURCE);
            list.CopyBufferRegion(&readback, 0, &alias, 0, 80);
            if let Err(e) = list.Close() {
                if let Ok(messages) = host.device.cast::<ID3D12InfoQueue>() {
                    for i in 0..messages.GetNumStoredMessages() {
                        let mut size = 0;
                        if messages.GetMessage(i, None, &mut size).is_err() || size == 0 {
                            continue;
                        }
                        let mut buffer = vec![0u64; size.div_ceil(8)];
                        let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                        if messages.GetMessage(i, Some(message), &mut size).is_ok() {
                            let message = &*message;
                            let text = std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength);
                            eprintln!("D3D12 severity {}: {}", message.Severity.0, String::from_utf8_lossy(text));
                        }
                    }
                }
                panic!("scatter list close failed: {e}");
            }
            queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.Signal(&fence, 1).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while fence.GetCompletedValue() < 1 {
                assert!(std::time::Instant::now() < deadline, "scatter queue did not finish");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_ne!(fence.GetCompletedValue(), u64::MAX, "D3D12 device was removed");
            if let Ok(messages) = host.device.cast::<ID3D12InfoQueue>() {
                for i in 0..messages.GetNumStoredMessages() {
                    let mut size = 0;
                    if messages.GetMessage(i, None, &mut size).is_err() || size == 0 {
                        continue;
                    }
                    let mut buffer = vec![0u64; size.div_ceil(8)];
                    let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    if messages.GetMessage(i, Some(message), &mut size).is_ok() {
                        let message = &*message;
                        if message.Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 {
                            let text = std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength);
                            panic!("D3D12 debug error: {}", String::from_utf8_lossy(text));
                        }
                    }
                }
            }
            let mut data = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut data)).unwrap();
            assert_eq!(std::slice::from_raw_parts(data.cast::<u8>(), 80), expected);
            readback.Unmap(0, None);
        }
    }
}
