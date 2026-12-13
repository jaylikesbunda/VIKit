#![cfg(all(windows, feature = "host"))]

#[path = "offline.rs"]
mod offline;
#[path = "graphics_gpu.rs"]
mod graphics_gpu;

use std::io::Read;
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use std::collections::BTreeMap;
use larp_shader::emit::{self, HostShader};
use larp_shader::native::{HwStage, RootType};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

fn corpus_bytes() -> Vec<u8> {
    let path = std::env::var_os("LARP_CORPUS_FILE").expect("LARP_CORPUS_FILE");
    let wanted = std::env::var("LARP_PIXEL_HASH").expect("LARP_PIXEL_HASH").to_ascii_lowercase();
    assert!(wanted.len() >= 16 && wanted.len() <= 64 && wanted.chars().all(|c| c.is_ascii_hexdigit()));
    let mut file = std::fs::File::open(path).expect("corpus");
    let mut found = None;
    loop {
        let mut header = [0u8; 37];
        if file.read(&mut header[..1]).expect("header") == 0 { break; }
        file.read_exact(&mut header[1..]).expect("header");
        let mut bytes = vec![0; u32::from_le_bytes(header[33..37].try_into().unwrap()) as usize];
        file.read_exact(&mut bytes).expect("container");
        let hash: String = header[1..33].iter().map(|b| format!("{b:02x}")).collect();
        if hash.starts_with(&wanted) {
            assert!(found.is_none(), "ambiguous shader hash");
            found = Some(bytes);
        }
    }
    found.expect("shader not found")
}

fn corpus_shader() -> HostShader {
    emit::set_host_max_wave(32);
    let mut shader = emit::translate(&corpus_bytes()).expect("translate");
    let mut validator = emit::validator::Validator::load(emit::validator::Validator::default_path().as_deref()).unwrap();
    validator.validate(&mut shader.dxil).expect("validate");
    shader
}

#[test]
#[ignore = "offline corpus shader inspection"]
fn inspect_corpus_pixel() {
    let shader = corpus_shader();
    eprintln!("stage={:?} user_data={:?} table_cbvs={:?} root_cbvs={:?} root_srvs={:?} root_uavs={:?}",
        shader.stage, shader.user_data, shader.table_cbvs, shader.root_cbvs, shader.root_srvs, shader.root_uavs);
    if let Some(path) = std::env::var_os("LARP_GPU_DXIL") {
        std::fs::write(path, &shader.dxil).expect("write DXIL");
    }
    if std::env::var_os("LARP_GPU_RESOURCE_REPORT").is_some() {
        let bytes = corpus_bytes();
        let container = larp_shader::Container::parse(&bytes).expect("container");
        let part = container.part(larp_shader::dxbc::FourCC::DXIL).expect("native part");
        let native = larp_shader::native_programs(part.data).expect("native programs").into_iter().find(|p| p.stage == HwStage::Ps).expect("pixel native");
        let program = larp_shader::ir::build(&native.code, native.wave64, native.vgprs).expect("IR");
        let structured = larp_shader::structure::structure(&program).expect("structure");
        let resources = larp_shader::resource::track(&program, &native.layout, native.stage, Some(&structured)).expect("resource tracking");
        eprintln!("native_layout={:?}\nnative_used={:?}", native.layout, native.used);
        for descriptor in &resources.descriptors {
            for source in descriptor.source.leaves() {
                if let larp_shader::resource::Source::Loaded { load, first } = source
                    && let Some((_, address)) = resources.scalar.iter().find(|(site, _)| site == load)
                    && let Some(root) = native.layout.get(address.param)
                {
                    let instruction = &program.blocks[descriptor.site.0].insts[descriptor.site.1];
                    eprintln!("resource role={:?} root={} offset={} dynamic={:?} instruction={} fields={:?}",
                        descriptor.role, root.slot, address.offset + 4 * u32::from(*first), address.dynamic, instruction.name(), instruction.fields);
                }
            }
        }
    }
    if std::env::var_os("LARP_GPU_PLAN").is_some() {
        let _ = resource_plan();
    }
}

fn buffer(device: &ID3D12Device, heap_type: D3D12_HEAP_TYPE, bytes: u64) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: bytes, Height: 1, DepthOrArraySize: 1,
        MipLevels: 1, Format: DXGI_FORMAT_UNKNOWN, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default()
    };
    let mut resource = None;
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut resource) }.expect("readback");
    resource.expect("readback object")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Raw,
    Typed,
    Texture1D,
    Texture2D,
    Texture3D,
    Texture2DArray,
}

impl View {
    fn slot(self) -> u32 {
        match self {
            Self::Raw => 1,
            Self::Typed => 2,
            Self::Texture1D => 3,
            Self::Texture2D => 4,
            Self::Texture3D => 5,
            Self::Texture2DArray => 6,
        }
    }
}

fn resource_plan() -> BTreeMap<(u8, u32), View> {
    use larp_shader::gfx10::Fields;
    use larp_shader::resource::{Role, Source};
    let bytes = corpus_bytes();
    let container = larp_shader::Container::parse(&bytes).expect("container");
    let part = container.part(larp_shader::dxbc::FourCC::DXIL).expect("native part");
    let native = larp_shader::native_programs(part.data).expect("native").into_iter().find(|p| p.stage == HwStage::Ps).expect("pixel");
    let program = larp_shader::ir::build(&native.code, native.wave64, native.vgprs).expect("IR");
    fn visit(block: usize, program: &larp_shader::ir::Program, marks: &mut [u8]) {
        assert_ne!(marks[block], 1, "data-dependent shader loop");
        if marks[block] == 2 { return; }
        marks[block] = 1;
        assert!(!matches!(program.blocks[block].exit, larp_shader::ir::Exit::Indirect), "indirect shader exit");
        for next in program.blocks[block].exit.successors() { visit(next, program, marks); }
        marks[block] = 2;
    }
    visit(0, &program, &mut vec![0; program.blocks.len()]);
    let structured = larp_shader::structure::structure(&program).expect("structure");
    let resources = larp_shader::resource::track(&program, &native.layout, native.stage, Some(&structured)).expect("resources");
    let mut plan = BTreeMap::new();
    for descriptor in &resources.descriptors {
        if descriptor.role == Role::Sampler {
            assert!(descriptor.source.leaves().iter().all(|s| matches!(s, Source::Constant(_))), "dynamic sampler");
            continue;
        }
        let instruction = &program.blocks[descriptor.site.0].insts[descriptor.site.1];
        assert!(!instruction.name().contains("store") && !instruction.name().contains("atomic"), "writable resource");
        let view = match &instruction.fields {
            Fields::Image { dim, .. } => match dim {
                0 => View::Texture1D, 1 => View::Texture2D, 2 => View::Texture3D, 5 => View::Texture2DArray,
                _ => panic!("unsupported texture dimension"),
            },
            Fields::Buffer { .. } if instruction.name().contains("_format_") => View::Typed,
            Fields::Buffer { .. } | Fields::Smem { .. } => View::Raw,
            _ => panic!("unsupported resource instruction"),
        };
        for source in descriptor.source.leaves() {
            let Source::Loaded { load, first } = source else { panic!("non-table resource") };
            let (_, address) = resources.scalar.iter().find(|(site, _)| site == load).expect("load address");
            let root = native.layout.get(address.param).expect("root");
            assert_eq!(root.root, RootType::Table);
            assert!(root.slot < 2 && address.dynamic.is_none());
            let offset = address.offset + 4 * u32::from(*first);
            assert_eq!(offset % 32, 0);
            let entry = offset / 32;
            assert!(entry < 64);
            if let Some(old) = plan.insert((root.slot, entry), view) {
                assert_eq!(old, view, "one table entry has incompatible view types");
            }
        }
    }
    eprintln!("bounded resource plan={plan:?}");
    plan
}

#[test]
#[ignore = "offline bounded corpus pixel benchmark"]
fn benchmark_corpus_pixel() {
    assert_eq!(std::env::var("LARP_BENCH_CONFIRM_BOUNDED").as_deref(), Ok("1"));
    assert_ne!(std::env::var("LARP_WARP").as_deref(), Ok("1"));
    assert!(std::env::var_os("LARP_VERTEX_HLSL").is_some());
    let pixel = corpus_shader();
    let plan = resource_plan();
    assert_eq!(pixel.stage, HwStage::Ps);
    assert!(pixel.root_uavs.is_empty());
    assert!(pixel.root_srvs.iter().all(|&slot| slot == emit::SLOT_TABLES));
    assert!(pixel.root_cbvs.iter().all(|slot| pixel.table_cbvs.iter().any(|x| x.0 == *slot)));
    let host = emit::host::Host::new().expect("hardware device");
    let device = &host.device;
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).expect("DXGI factory");
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).expect("device adapter");
        let desc = adapter.GetDesc1().expect("adapter description");
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..len]);
        let wanted = std::env::var("LARP_OFFLINE_ADAPTER").expect("LARP_OFFLINE_ADAPTER");
        assert!(name.to_ascii_lowercase().contains(&wanted.to_ascii_lowercase()), "unexpected adapter: {name}");
        eprintln!("benchmark adapter={name}");
    }
    let vs = graphics_gpu::vertex_shader(&pixel);
    let root = offline::runtime_root(&host, &[(&vs, D3D12_SHADER_VISIBILITY_VERTEX), (&pixel, D3D12_SHADER_VISIBILITY_PIXEL)], false).expect("root");
    let pipeline = host.pipeline_with(&root, &vs.dxil, &pixel.dxil).expect("graphics PSO");
    let mut words = [0u32; 512];
    words[35] = 0xff00_0000;
    let data = graphics_gpu::upload(device, &words);
    let mut table_words = [1u32; 128];
    for (&(slot, entry), &view) in &plan {
        table_words[usize::from(slot) * 64 + entry as usize] = view.slot();
    }
    let tables = graphics_gpu::upload(device, &table_words);
    let texels = graphics_gpu::upload(device, &[0.25f32.to_bits(), 0.25f32.to_bits(), 0.25f32.to_bits(), 1.0f32.to_bits()]);
    let width = std::env::var("LARP_BENCH_WIDTH").ok().and_then(|x| x.parse::<u32>().ok()).unwrap_or(1920);
    let height = std::env::var("LARP_BENCH_HEIGHT").ok().and_then(|x| x.parse::<u32>().ok()).unwrap_or(1080);
    assert!(width > 0 && width <= 1920 && height > 0 && height <= 1080);
    let float_target = std::env::var("LARP_BENCH_FORMAT").as_deref() == Ok("float");
    let target_format = if float_target { DXGI_FORMAT_R32G32B32A32_FLOAT } else { DXGI_FORMAT_R32G32B32A32_UINT };
    let pitch = (width * 16).next_multiple_of(256);
    let readback = buffer(device, D3D12_HEAP_TYPE_READBACK, u64::from(pitch) * u64::from(height));
    let stamps = buffer(device, D3D12_HEAP_TYPE_READBACK, 60 * 8);
    unsafe {
        let mut textures = Vec::new();
        for view in [View::Texture1D, View::Texture2D, View::Texture3D, View::Texture2DArray] {
            if !plan.values().any(|&v| v == view) { continue; }
            let dimension = match view {
                View::Texture1D => D3D12_RESOURCE_DIMENSION_TEXTURE1D,
                View::Texture3D => D3D12_RESOURCE_DIMENSION_TEXTURE3D,
                _ => D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            };
            let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: dimension, Width: 1, Height: 1, DepthOrArraySize: 1, MipLevels: 1,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, ..Default::default()
            };
            let mut resource: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut resource).expect("sampled texture");
            textures.push((view, resource.expect("sampled texture object")));
        }
        let mut target = None;
        let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: u64::from(width), Height: height,
            DepthOrArraySize: 1, MipLevels: 1, Format: target_format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, ..Default::default()
        };
        device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_RENDER_TARGET, None, &mut target).expect("target");
        let target: ID3D12Resource = target.expect("target resource");
        let rtvs: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default()
        }).expect("RTV heap");
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&target, None, rtv);
        let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 8,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
        }).expect("view heap");
        let samplers: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, NumDescriptors: 1,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
        }).expect("sampler heap");
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let cpu = heap.GetCPUDescriptorHandleForHeapStart();
        let gpu = heap.GetGPUDescriptorHandleForHeapStart();
        for (slot, resource, count) in [(1usize, &data, 512), (7usize, &tables, 128)] {
            let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS, ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Buffer: D3D12_BUFFER_SRV {
                    FirstElement: 0, NumElements: count, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                }},
            };
            device.CreateShaderResourceView(resource, Some(&srv), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + slot * step });
        }
        let typed = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT, ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Buffer: D3D12_BUFFER_SRV {
                FirstElement: 0, NumElements: 128, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_NONE,
            }},
        };
        device.CreateShaderResourceView(&data, Some(&typed), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + 2 * step });
        for (view, resource) in &textures {
            let (dimension, value) = match view {
                View::Texture1D => (D3D12_SRV_DIMENSION_TEXTURE1D, D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture1D: D3D12_TEX1D_SRV { MipLevels: 1, ..Default::default() } }),
                View::Texture2D => (D3D12_SRV_DIMENSION_TEXTURE2D, D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } }),
                View::Texture3D => (D3D12_SRV_DIMENSION_TEXTURE3D, D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture3D: D3D12_TEX3D_SRV { MipLevels: 1, ..Default::default() } }),
                View::Texture2DArray => (D3D12_SRV_DIMENSION_TEXTURE2DARRAY, D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2DArray: D3D12_TEX2D_ARRAY_SRV { MipLevels: 1, ArraySize: 1, ..Default::default() } }),
                _ => unreachable!(),
            };
            let srv = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT, ViewDimension: dimension,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING, Anonymous: value,
            };
            device.CreateShaderResourceView(resource, Some(&srv), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + view.slot() as usize * step });
        }
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
        }).unwrap_or_else(|e| panic!("queue: {e}; device reason: {:?}", device.GetDeviceRemovedReason()));
        let frequency = queue.GetTimestampFrequency().expect("frequency") as f64;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("allocator");
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, &pipeline).expect("command list");
        for (_, texture) in &textures {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&texels), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0, Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R32G32B32A32_FLOAT, Width: 1, Height: 1, Depth: 1, RowPitch: 256 },
                }},
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::transmute_copy(texture), Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_COPY_DEST, StateAfter: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                }) },
            }]);
        }
        let mut query = None;
        device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 60, NodeMask: 0 }, &mut query).expect("query heap");
        let query: ID3D12QueryHeap = query.expect("query");
        list.SetDescriptorHeaps(&[Some(heap.clone()), Some(samplers.clone())]);
        list.SetGraphicsRootSignature(&root);
        let dwords = pixel.user_data_dwords();
        let mut parameter = 0;
        if dwords > 0 {
            let mut words = vec![0u32; dwords as usize];
            for user in &pixel.user_data {
                if user.root == RootType::Table { words[user.index as usize] = u32::from(user.slot) * 64 * 32; }
                if user.root == RootType::Other(emit::USER_TABLE_WORD) {
                    words[user.index as usize] = plan.get(&(user.slot, user.dword / 8)).expect("direct table entry").slot();
                }
                if user.root == RootType::Constants && user.dword == 0 { words[user.index as usize] = 1; }
            }
            list.SetGraphicsRoot32BitConstants(parameter, dwords, words.as_ptr().cast(), 0);
            parameter += 1;
        }
        for _ in &pixel.root_cbvs {
            list.SetGraphicsRootConstantBufferView(parameter, data.GetGPUVirtualAddress());
            parameter += 1;
        }
        for _ in &pixel.root_srvs {
            list.SetGraphicsRootDescriptorTable(parameter, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + (7 * step) as u64 });
            parameter += 1;
        }
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.ClearRenderTargetView(rtv, if float_target { &[0.125, 0.25, 0.375, 0.5] } else { &[0.0; 4] }, None);
        list.RSSetViewports(&[D3D12_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: width as f32, Height: height as f32, MinDepth: 0.0, MaxDepth: 1.0 }]);
        list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 }]);
        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        for _ in 0..3 { list.DrawInstanced(3, 1, 0, 0); }
        for n in 0..30 {
            list.EndQuery(&query, D3D12_QUERY_TYPE_TIMESTAMP, 2 * n);
            list.DrawInstanced(3, 1, 0, 0);
            list.EndQuery(&query, D3D12_QUERY_TYPE_TIMESTAMP, 2 * n + 1);
        }
        list.ResolveQueryData(&query, D3D12_QUERY_TYPE_TIMESTAMP, 0, 60, &stamps, 0);
        list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::transmute_copy(&target), Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: D3D12_RESOURCE_STATE_RENDER_TARGET, StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
            }) },
        }]);
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&readback), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0, Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: target_format, Width: width, Height: height, Depth: 1, RowPitch: pitch },
            }},
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&target), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        list.Close().expect("close");
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
        queue.ExecuteCommandLists(&[Some(list.cast().expect("command list interface"))]);
        queue.Signal(&fence, 1).expect("signal");
        let start = Instant::now();
        loop {
            let done = fence.GetCompletedValue();
            assert_ne!(done, u64::MAX, "device removed: {:?}", device.GetDeviceRemovedReason());
            if done >= 1 { break; }
            assert!(start.elapsed() < Duration::from_secs(30), "benchmark GPU wait timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        if std::env::var_os("LARP_D3D12_DEBUG").is_some() {
            if let Ok(info) = device.cast::<ID3D12InfoQueue>() {
                let mut errors = Vec::new();
                for i in 0..info.GetNumStoredMessages() {
                    let mut size = 0;
                    if info.GetMessage(i, None, &mut size).is_err() || size == 0 { continue; }
                    let mut storage = vec![0u64; size.div_ceil(8)];
                    let message = storage.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    if info.GetMessage(i, Some(message), &mut size).is_ok() {
                        let message = &*message;
                        if message.Severity == D3D12_MESSAGE_SEVERITY_ERROR || message.Severity == D3D12_MESSAGE_SEVERITY_CORRUPTION {
                            errors.push(String::from_utf8_lossy(std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength)).into_owned());
                        }
                    }
                }
                assert!(errors.is_empty(), "D3D12 debug errors: {errors:?}");
                eprintln!("D3D12 debug layer: no errors");
            } else {
                eprintln!("D3D12 debug layer: unavailable");
            }
        }
        let mut ptr = std::ptr::null_mut();
        stamps.Map(0, None, Some(&mut ptr)).expect("map timestamps");
        let ticks = std::slice::from_raw_parts(ptr.cast::<u64>(), 60);
        let mut times: Vec<_> = ticks.chunks_exact(2).map(|v| (v[1] - v[0]) as f64 * 1e6 / frequency).collect();
        times.sort_by(f64::total_cmp);
        stamps.Unmap(0, None);
        let median = (times[14] + times[15]) / 2.0;
        eprintln!("corpus_pixel width={width} height={height} runs=30 median_us={median:.6}");
        readback.Map(0, None, Some(&mut ptr)).expect("map pixels");
        let data = std::slice::from_raw_parts(ptr.cast::<u8>(), pitch as usize * height as usize);
        if float_target {
            let clear: Vec<u8> = [0.125f32, 0.25, 0.375, 0.5].into_iter().flat_map(f32::to_le_bytes).collect();
            assert!(data.chunks_exact(16).any(|pixel| pixel != clear), "draw produced only the clear value");
        } else {
            assert!(data.iter().any(|&x| x != 0), "draw produced only the clear value");
        }
        if let Some(path) = std::env::var_os("LARP_GPU_OUTPUT") {
            std::fs::write(path, data).expect("write pixels");
        }
        readback.Unmap(0, None);
    }
}
