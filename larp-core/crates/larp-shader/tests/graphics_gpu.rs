#![cfg(all(windows, feature = "host"))]

#[path = "offline.rs"]
mod offline;

use larp_shader::emit::{self, HostShader};
use larp_shader::native::{HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource};
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

fn debug_errors(device: &ID3D12Device) -> Option<Vec<String>> {
    let queue = device.cast::<ID3D12InfoQueue>().ok()?;
    let mut errors = Vec::new();
    unsafe {
        for i in 0..queue.GetNumStoredMessages() {
            let mut size = 0;
            if queue.GetMessage(i, None, &mut size).is_err() || size == 0 { continue; }
            let mut storage = vec![0u64; size.div_ceil(8)];
            let message = storage.as_mut_ptr().cast::<D3D12_MESSAGE>();
            if queue.GetMessage(i, Some(message), &mut size).is_ok() {
                let message = &*message;
                if message.Severity == D3D12_MESSAGE_SEVERITY_ERROR || message.Severity == D3D12_MESSAGE_SEVERITY_CORRUPTION {
                    errors.push(String::from_utf8_lossy(std::slice::from_raw_parts(message.pDescription, message.DescriptionByteLength)).into_owned());
                }
            }
        }
    }
    Some(errors)
}

fn graphics_pipeline(device: &ID3D12Device, root: &ID3D12RootSignature, vs: &[u8], ps: &[u8]) -> ID3D12PipelineState {
    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        pRootSignature: unsafe { std::mem::transmute_copy(root) },
        VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.as_ptr().cast(), BytecodeLength: vs.len() },
        PS: D3D12_SHADER_BYTECODE { pShaderBytecode: ps.as_ptr().cast(), BytecodeLength: ps.len() },
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(), ..Default::default()
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
    desc.RTVFormats[0] = DXGI_FORMAT_R32_UINT;
    unsafe { device.CreateGraphicsPipelineState(&desc) }.expect("graphics pipeline")
}

fn pixel_shader() -> Result<HostShader, String> {
    let words: [u32; 14] = [
        0xbe85_0380, 0xf408_0202, 0xfa00_0000, 0xf420_0404, 0xfa00_0000,
        0xf408_0302, 0xfa00_0020, 0xf420_0446, 0xfa00_0000, 0x8012_1110,
        0x7e00_0212, 0xf800_0801, 0x0000_0000, 0xbf81_0000,
    ];
    let layout = vec![RootParam {
        root: RootType::Table, table_offset_dwords: 0, sgprs: 1,
        base_register: 0, user_data: 4, slot: 2,
    }];
    let used = [ResourceType::Cbv, ResourceType::Srv].into_iter().enumerate().map(|(i, kind)| UsedResource {
        kind, root: RootType::Table, table_offset_dwords: i as u32 * 8,
        lower_bound: i as u32, stride: 1, dwords: 4, user_data: 4, slot: 2,
    }).collect();
    let native = NativeProgram {
        stage: HwStage::Ps, wave64: false, vgprs: 1, layout, used,
        io: StageIo::Ps { inputs: Vec::new(), input_addr: 0, db_shader_control: 0, cb_shader_mask: 1, patches: Vec::new() },
        code: words.iter().flat_map(|word| word.to_le_bytes()).collect(),
    };
    emit_pixel(native)
}

fn texture_pixel_shader() -> Result<HostShader, String> {
    let words: [u32; 30] = [
        0xbe85_0380, 0xf40c_0202, 0xfa00_0000, 0xf408_0402, 0xfa00_0020,
        0x1004_00ff, 0x3e00_0000, 0x1006_02ff, 0x3e00_0000, 0x7e08_0280,
        0x7e12_0f00, 0x7e14_0f01, 0x360a_1281, 0x7d84_0a80,
        0x7e0c_0280, 0x7e0e_0280, 0x7e10_0280, 0xbe94_3c6a,
        0xf080_0108, 0x0082_0602,
        0xf090_0108, 0x0082_0702,
        0xf000_0108, 0x0002_0809,
        0x3a0c_0d07, 0x3a0c_0d08, 0xbefe_0314,
        0xf800_0801, 0x0000_0006, 0xbf81_0000,
    ];
    let layout = vec![RootParam {
        root: RootType::Table, table_offset_dwords: 0, sgprs: 1,
        base_register: 0, user_data: 4, slot: 2,
    }];
    let used = [(ResourceType::Srv, 0, 8), (ResourceType::Sampler, 8, 4)]
        .into_iter().map(|(kind, table_offset_dwords, dwords)| UsedResource {
            kind, root: RootType::Table, table_offset_dwords,
            lower_bound: 0, stride: 1, dwords, user_data: 4, slot: 2,
        }).collect();
    let native = NativeProgram {
        stage: HwStage::Ps, wave64: false, vgprs: 11, layout, used,
        io: StageIo::Ps { inputs: Vec::new(), input_addr: (1 << 8) | (1 << 9), db_shader_control: 0, cb_shader_mask: 1, patches: Vec::new() },
        code: words.iter().flat_map(|word| word.to_le_bytes()).collect(),
    };
    emit_pixel(native)
}

fn emit_pixel(native: NativeProgram) -> Result<HostShader, String> {
    let program = larp_shader::ir::build(&native.code, native.wave64, native.vgprs).map_err(|e| e.to_string())?;
    let structured = larp_shader::structure::structure(&program).map_err(|e| e.to_string())?;
    let io = larp_shader::io::raise(&program, &native).map_err(|e| e.to_string())?;
    let resources = larp_shader::resource::track(&program, &native.layout, native.stage, Some(&structured)).map_err(|e| e.to_string())?;
    let position = matches!(&native.io, StageIo::Ps { input_addr, .. } if input_addr & (3 << 8) != 0);
    let mut parts: Vec<(&[u8; 4], &[u8], u32, u32, u8)> = vec![(b"OSG1", b"SV_Target\0", 64, 1, 1)];
    if position {
        parts.push((b"ISG1", b"SV_Position\0", 1, 3, 15));
    }
    let header = 32 + 4 * parts.len();
    let mut bytes = vec![0u8; header + 60 * parts.len()];
    let total = bytes.len() as u32;
    bytes[..4].copy_from_slice(b"DXBC");
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    bytes[24..28].copy_from_slice(&total.to_le_bytes());
    bytes[28..32].copy_from_slice(&(parts.len() as u32).to_le_bytes());
    for (i, (fourcc, name, kind, component, mask)) in parts.into_iter().enumerate() {
        let at = header + 60 * i;
        bytes[32 + 4 * i..36 + 4 * i].copy_from_slice(&(at as u32).to_le_bytes());
        bytes[at..at + 4].copy_from_slice(fourcc);
        bytes[at + 4..at + 8].copy_from_slice(&52u32.to_le_bytes());
        bytes[at + 8..at + 12].copy_from_slice(&1u32.to_le_bytes());
        bytes[at + 12..at + 16].copy_from_slice(&8u32.to_le_bytes());
        bytes[at + 20..at + 24].copy_from_slice(&40u32.to_le_bytes());
        bytes[at + 28..at + 32].copy_from_slice(&kind.to_le_bytes());
        bytes[at + 32..at + 36].copy_from_slice(&component.to_le_bytes());
        bytes[at + 40] = mask;
        bytes[at + 48..at + 48 + name.len()].copy_from_slice(name);
    }
    let container = larp_shader::Container::parse(&bytes).map_err(|e| e.to_string())?;
    emit::set_host_max_wave(32);
    emit::emit(&container, &native, &program, &structured, &io, &resources).map_err(|e| e.to_string())
}

#[test]
#[ignore = "offline synthetic pixel translation"]
fn synthetic_pixel_validates() {
    let mut shader = if std::env::var("LARP_PIXEL_CASE").as_deref() == Ok("texture") {
        texture_pixel_shader()
    } else { pixel_shader() }.expect("translate pixel shader");
    let mut validator = emit::validator::Validator::load(emit::validator::Validator::default_path().as_deref()).unwrap();
    validator.validate(&mut shader.dxil).expect("validate pixel shader");
    eprintln!("pixel_root_cbvs={:?} pixel_root_srvs={:?} table_cbvs={:?} user_data={:?}",
        shader.root_cbvs, shader.root_srvs, shader.table_cbvs, shader.user_data);
}

pub(crate) fn upload(device: &ID3D12Device, words: &[u32]) -> ID3D12Resource {
    let bytes = (words.len() * 4).max(256).next_multiple_of(256);
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: bytes as u64, Height: 1, DepthOrArraySize: 1,
        MipLevels: 1, Format: DXGI_FORMAT_UNKNOWN, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default()
    };
    let mut resource = None;
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut resource).expect("upload buffer");
        let resource: ID3D12Resource = resource.expect("upload resource");
        let mut ptr = std::ptr::null_mut();
        resource.Map(0, None, Some(&mut ptr)).expect("map upload");
        ptr.cast::<u32>().write_bytes(0, bytes / 4);
        std::ptr::copy_nonoverlapping(words.as_ptr(), ptr.cast::<u32>(), words.len());
        resource.Unmap(0, None);
        resource
    }
}

pub(crate) fn vertex_shader(pixel: &HostShader) -> HostShader {
    let mut vs = emit::host::stub_vs(pixel).expect("vertex metadata");
    let dir = std::env::temp_dir();
    let stem = format!("larp-offline-vs-{}", std::process::id());
    let source = dir.join(format!("{stem}.hlsl"));
    let output = dir.join(format!("{stem}.dxil"));
    let text = std::env::var_os("LARP_VERTEX_HLSL").map(|path| std::fs::read_to_string(path).expect("vertex source"))
        .unwrap_or_else(|| "float4 main(uint i : SV_VertexID) : SV_Position { float2 p = i == 0 ? float2(-1,-1) : i == 1 ? float2(-1,3) : float2(3,-1); return float4(p,0,1); }".into());
    std::fs::write(&source, text).unwrap();
    let dxc = std::env::var_os("LARP_OFFLINE_DXC").expect("LARP_OFFLINE_DXC");
    let result = std::process::Command::new(dxc).args(["-T", "vs_6_6", "-E", "main", "-Fo"]).arg(&output).arg(&source).output().expect("compile vertex shader");
    let _ = std::fs::remove_file(&source);
    assert!(result.status.success(), "vertex shader: {}", String::from_utf8_lossy(&result.stderr));
    vs.dxil = std::fs::read(&output).expect("read vertex shader");
    let _ = std::fs::remove_file(output);
    vs
}

fn render(pixel: &HostShader, mode: &str) -> Vec<u32> {
    let host = emit::host::Host::new().expect("D3D12 device");
    let device = &host.device;
    let vs = vertex_shader(pixel);
    let root = offline::runtime_root(&host, &[(&vs, D3D12_SHADER_VISIBILITY_VERTEX), (pixel, D3D12_SHADER_VISIBILITY_PIXEL)], false).expect("graphics root signature");
    let pipeline = graphics_pipeline(device, &root, &vs.dxil, &pixel.dxil);
    let cbv = if mode == "heap-constant" { upload(device, &[0, 0, 0, 0, 17]) } else { upload(device, &[17]) };
    let aligned_cbv = upload(device, &[17]);
    let srv = if mode == "unaligned" { upload(device, &[0, 23]) } else { upload(device, &[23]) };
    let aligned = upload(device, &[23]);
    let zeros = upload(device, &[]);
    let srv_word = 2 | if mode == "unaligned" { 4 << 19 } else { 0 };
    let cbv_word = if mode == "heap-constant" { emit::CONSTANTS_IN_HEAP | 1 } else { 1 };
    let tables = upload(device, &[cbv_word, srv_word]);
    let meta = upload(device, &[]);
    let mut texels = vec![0u32; 24 * 64];
    for y in 0..16 {
        for x in 0..16 {
            texels[y * 64 + x * 4] = (0.125f32 + x as f32 / 64.0 + y as f32 / 1024.0).to_bits();
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            texels[(16 + y) * 64 + x * 4] = (0.5f32 + x as f32 / 16.0 + y as f32 / 128.0).to_bits();
        }
    }
    let texture_upload = (mode == "texture").then(|| upload(device, &texels));
    let texture_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: 8, Height: 8, DepthOrArraySize: 1,
        MipLevels: 1, Format: DXGI_FORMAT_R32_UINT, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, ..Default::default()
    };
    let default_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let read_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let read_desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: 2048, Height: 1, DepthOrArraySize: 1,
        MipLevels: 1, Format: DXGI_FORMAT_UNKNOWN, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ..Default::default()
    };
    unsafe {
        let texture = if texture_upload.is_some() {
            let desc = D3D12_RESOURCE_DESC {
                Width: 16, Height: 16, MipLevels: 2, Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                Flags: D3D12_RESOURCE_FLAG_NONE, ..texture_desc
            };
            let mut texture: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(&default_heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut texture).expect("sample texture");
            Some(texture.expect("sample texture object"))
        } else { None };
        let mut target = None;
        device.CreateCommittedResource(&default_heap, D3D12_HEAP_FLAG_NONE, &texture_desc, D3D12_RESOURCE_STATE_RENDER_TARGET, None, &mut target).expect("render target");
        let target: ID3D12Resource = target.expect("target resource");
        let mut readback = None;
        device.CreateCommittedResource(&read_heap, D3D12_HEAP_FLAG_NONE, &read_desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut readback).expect("readback");
        let readback: ID3D12Resource = readback.expect("readback resource");
        let rtv: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default()
        }).expect("RTV heap");
        let rtv_handle = rtv.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&target, None, rtv_handle);
        let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 4,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
        }).expect("view heap");
        let samplers: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, NumDescriptors: 3,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0,
        }).expect("sampler heap");
        let sampler_step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) as usize;
        let sampler_handle = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: samplers.GetCPUDescriptorHandleForHeapStart().ptr + 2 * sampler_step };
        device.CreateSampler(&D3D12_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_POINT, AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP, AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MaxAnisotropy: 1, ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER, MaxLOD: 1.0, ..Default::default()
        }, sampler_handle);
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let cpu = heap.GetCPUDescriptorHandleForHeapStart();
        let gpu = heap.GetGPUDescriptorHandleForHeapStart();
        for (index, resource) in [(1usize, &cbv), (2, &srv), (3, &tables)] {
            let handle = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + index * step };
            if index == 1 && let Some(texture) = &texture {
                let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32G32B32A32_FLOAT, ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 2, ..Default::default() } },
                };
                device.CreateShaderResourceView(texture, Some(&view), handle);
                continue;
            }
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS, ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Buffer: D3D12_BUFFER_SRV {
                    FirstElement: 0, NumElements: 64, StructureByteStride: 0, Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                }},
            };
            if mode == "null" && index != 3 {
                device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&view), handle);
            } else {
                device.CreateShaderResourceView(resource, Some(&view), handle);
            }
        }
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
        }).unwrap_or_else(|error| panic!("queue: {error}; device reason: {:?}; D3D12 errors: {:?}", device.GetDeviceRemovedReason(), debug_errors(device)));
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("allocator");
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, &pipeline).expect("command list");
        if let (Some(texture), Some(source)) = (&texture, &texture_upload) {
            for (subresource, size, offset) in [(0, 16, 0), (1, 8, 4096)] {
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(texture), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(source), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: offset, Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R32G32B32A32_FLOAT, Width: size, Height: size, Depth: 1, RowPitch: 256 },
                    }},
                };
                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            }
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 { Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::transmute_copy(texture), Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_COPY_DEST, StateAfter: D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                }) },
            }]);
        }
        list.SetDescriptorHeaps(&[Some(heap.clone()), Some(samplers.clone())]);
        list.SetGraphicsRootSignature(&root);
        let dwords = pixel.user_data_dwords();
        let mut parameter = 0;
        if dwords > 0 {
            let mut constants = vec![0u32; dwords as usize];
            for user in &pixel.user_data {
                if user.root == RootType::Other(emit::USER_TABLE_WORD) {
                    constants[user.index as usize] = if user.dword == 0 { cbv_word } else { srv_word };
                }
            }
            list.SetGraphicsRoot32BitConstants(parameter, dwords, constants.as_ptr().cast(), 0);
            parameter += 1;
        }
        for slot in &pixel.root_cbvs {
            let &(_, _, entry) = pixel.table_cbvs.iter().find(|x| x.0 == *slot).expect("table CBV");
            let resource = if mode == "null" { &zeros } else if entry == 0 && mode == "heap-constant" { &aligned_cbv } else if entry == 0 { &cbv } else if mode == "unaligned" { &aligned } else { &srv };
            list.SetGraphicsRootConstantBufferView(parameter, resource.GetGPUVirtualAddress());
            parameter += 1;
        }
        for slot in &pixel.root_srvs {
            if *slot == emit::SLOT_TABLES {
                list.SetGraphicsRootDescriptorTable(parameter, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + (3 * step) as u64 });
            } else {
                list.SetGraphicsRootShaderResourceView(parameter, meta.GetGPUVirtualAddress());
            }
            parameter += 1;
        }
        assert!(pixel.root_uavs.is_empty());
        list.OMSetRenderTargets(1, Some(&rtv_handle), false, None);
        list.RSSetViewports(&[D3D12_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: 8.0, Height: 8.0, MinDepth: 0.0, MaxDepth: 1.0 }]);
        list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: 8, bottom: 8 }]);
        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list.DrawInstanced(3, 1, 0, 0);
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
                Offset: 0, Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R32_UINT, Width: 8, Height: 8, Depth: 1, RowPitch: 256 },
            }},
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&target), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        list.Close().expect("close list");
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("fence");
        queue.ExecuteCommandLists(&[Some(list.cast().expect("command list"))]);
        queue.Signal(&fence, 1).expect("signal");
        let start = Instant::now();
        loop {
            let done = fence.GetCompletedValue();
            assert_ne!(done, u64::MAX, "graphics device removed");
            if done >= 1 { break; }
            assert!(start.elapsed() < Duration::from_secs(30), "graphics wait timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        if std::env::var_os("LARP_D3D12_DEBUG").is_some() {
            if let Some(errors) = debug_errors(device) {
                assert!(errors.is_empty(), "D3D12 debug errors: {errors:?}");
                eprintln!("D3D12 debug layer: no errors");
            } else {
                eprintln!("D3D12 debug layer: unavailable");
            }
        }
        let mut ptr = std::ptr::null_mut();
        readback.Map(0, None, Some(&mut ptr)).expect("map readback");
        let pixels = (0..8).flat_map(|y| (0..8).map(move |x| ptr.cast::<u32>().add(y * 64 + x).read())).collect();
        readback.Unmap(0, None);
        pixels
    }
}

#[test]
#[ignore = "offline D3D12 graphics draw and readback"]
fn synthetic_pixel_readback() {
    if let Some(path) = std::env::var_os("LARP_WARP_DLL") {
        use std::os::windows::ffi::OsStrExt;
        assert_eq!(std::env::var("LARP_WARP").as_deref(), Ok("1"));
        let path: Vec<u16> = path.encode_wide().chain(std::iter::once(0)).collect();
        let module = unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(path.as_ptr()) };
        assert!(!module.is_null(), "could not load WARP DLL: {}", std::io::Error::last_os_error());
    }
    let mode = std::env::var("LARP_PIXEL_CASE").unwrap_or_else(|_| "aligned".into());
    assert!(matches!(mode.as_str(), "aligned" | "null" | "unaligned" | "heap-constant" | "texture"));
    let mut pixel = if mode == "texture" { texture_pixel_shader() } else { pixel_shader() }.expect("translate pixel shader");
    let mut validator = emit::validator::Validator::load(emit::validator::Validator::default_path().as_deref()).unwrap();
    validator.validate(&mut pixel.dxil).expect("validate pixel shader");
    if let Some(path) = std::env::var_os("LARP_EXPECT_DXIL") {
        assert_eq!(pixel.dxil, std::fs::read(path).expect("read reference DXIL"));
    }
    if let Some(path) = std::env::var_os("LARP_GPU_DXIL") {
        std::fs::write(path, &pixel.dxil).expect("write pixel DXIL");
    }
    let cbv_promoted = std::env::var("LARP_GFX_TABLE_CBVS").ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0) > 0;
    let view_promoted = std::env::var("LARP_GFX_VIEW_CBVS").as_deref() == Ok("1");
    if mode != "texture" {
        assert_eq!(pixel.table_cbvs.iter().any(|x| x.2 == 0), cbv_promoted);
        assert_eq!(pixel.table_cbvs.iter().any(|x| x.2 == 1), view_promoted);
    }
    let pixels = render(&pixel, &mode);
    let expected: Vec<_> = (0..64).map(|i| {
        if mode == "texture" {
            if i % 2 == 0 {
                let x = (i % 8) as f32;
                let y = (i / 8) as f32;
                let implicit = (0.5f32 + x / 16.0 + y / 128.0).to_bits();
                let explicit = (0.125f32 + (2.0 * x + 1.0) / 64.0 + (2.0 * y + 1.0) / 1024.0).to_bits();
                let loaded = (0.125f32 + x / 64.0 + y / 1024.0).to_bits();
                implicit ^ explicit ^ loaded
            } else { 0 }
        } else if mode == "null" { 0 } else { 40 }
    }).collect();
    assert_eq!(pixels, expected);
    if let Some(path) = std::env::var_os("LARP_GPU_OUTPUT") {
        std::fs::write(path, pixels.iter().flat_map(|p| p.to_le_bytes()).collect::<Vec<_>>()).unwrap();
    }
    eprintln!("pixel readback: mode={mode} pixels={}", pixels.len());
}
