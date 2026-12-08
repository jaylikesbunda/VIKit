//! The menu's own D3D12 pass: one pipeline, one font atlas, one vertex buffer.

use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{PCSTR, s};

use crate::host::{Host, transition};

use super::layout::DrawList;

const SOURCE: &str = r#"
#define RS "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT), RootConstants(num32BitConstants=2, b0, visibility=SHADER_VISIBILITY_VERTEX), DescriptorTable(SRV(t0, numDescriptors=1), visibility=SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter=FILTER_MIN_MAG_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, addressV=TEXTURE_ADDRESS_CLAMP, visibility=SHADER_VISIBILITY_PIXEL)"
cbuffer Screen : register(b0) { float2 size; };
Texture2D<float> atlas : register(t0);
SamplerState point_ : register(s0);
struct In { float2 at : POSITION; float2 uv : TEXCOORD0; float4 col : COLOR0; float mode : TEXCOORD1; };
struct Out { float4 at : SV_Position; float2 uv : TEXCOORD0; float4 col : COLOR0; float mode : TEXCOORD1; };
[RootSignature(RS)]
Out vs(In v) {
    Out o;
    o.at = float4(v.at.x / size.x * 2.0 - 1.0, 1.0 - v.at.y / size.y * 2.0, 0.0, 1.0);
    o.uv = v.uv;
    o.col = v.col;
    o.mode = v.mode;
    return o;
}
[RootSignature(RS)]
float4 ps(Out v) : SV_Target {
    float a = lerp(1.0, atlas.Sample(point_, v.uv).r, v.mode);
    return float4(v.col.rgb, v.col.a * a);
}
"#;

const VERTEX_BYTES: usize = 9 * 4;
const RINGS: usize = 4;
const RING_BYTES: usize = 256 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    x: f32,
    y: f32,
    u: f32,
    v: f32,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
    mode: f32,
}

struct Ring {
    buffer: ID3D12Resource,
    data: *mut u8,
    capacity: usize,
}

// SAFETY: the pointer is a persistently mapped upload range owned by `buffer`;
// it is only written on the presenter's thread.
unsafe impl Send for Ring {}

struct Atlas {
    texture: ID3D12Resource,
    heap: ID3D12DescriptorHeap,
}

pub struct Renderer {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    // Kept alive for the process; the atlas upload is read by the GPU.
    keep: Vec<ID3D12Resource>,
    atlas: Option<Atlas>,
    rings: Vec<Ring>,
    failed: bool,
}

fn compile(entry: PCSTR, target: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut code: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call.
    unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("menu"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            None,
        )?;
    }
    code.ok_or_else(windows::core::Error::empty)
}

impl Renderer {
    fn new(host: &Host, format: DXGI_FORMAT) -> windows::core::Result<Renderer> {
        let (vs, ps) = (
            compile(s!("vs"), s!("vs_5_1"))?,
            compile(s!("ps"), s!("ps_5_1"))?,
        );        // SAFETY: the blobs' own bytes, alive through the calls.
        unsafe {
            let bytes = |b: &ID3DBlob| {
                std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())
            };
            let device = &host.device;
            let root: ID3D12RootSignature = match device.CreateRootSignature(0, bytes(&vs)) {
                Ok(root) => root,
                Err(error) => {
                    tracing::warn!(%error, "menu: root signature refused");
                    return Err(error);
                }
            };
            let code = |b: &ID3DBlob| D3D12_SHADER_BYTECODE {
                pShaderBytecode: b.GetBufferPointer(),
                BytecodeLength: b.GetBufferSize(),
            };
            let elements = [
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("POSITION"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 0,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("TEXCOORD"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 8,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("COLOR"),
                    SemanticIndex: 0,
                    Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 16,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
                D3D12_INPUT_ELEMENT_DESC {
                    SemanticName: s!("TEXCOORD"),
                    SemanticIndex: 1,
                    Format: DXGI_FORMAT_R32_FLOAT,
                    InputSlot: 0,
                    AlignedByteOffset: 32,
                    InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                    InstanceDataStepRate: 0,
                },
            ];
            let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                VS: code(&vs),
                PS: code(&ps),
                InputLayout: D3D12_INPUT_LAYOUT_DESC {
                    pInputElementDescs: elements.as_ptr(),
                    NumElements: elements.len() as u32,
                },
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    FrontCounterClockwise: false.into(),
                    DepthBias: 0,
                    DepthBiasClamp: 0.0,
                    SlopeScaledDepthBias: 0.0,
                    DepthClipEnable: false.into(),
                    MultisampleEnable: false.into(),
                    AntialiasedLineEnable: false.into(),
                    ForcedSampleCount: 0,
                    ConservativeRaster: D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
                },
                // A colour-only pass: the zeroed description has an invalid
                // `DepthFunc`, so every field is named.
                DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                    DepthEnable: false.into(),
                    DepthWriteMask: D3D12_DEPTH_WRITE_MASK_ZERO,
                    DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
                    StencilEnable: false.into(),
                    StencilReadMask: 0,
                    StencilWriteMask: 0,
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
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                ..Default::default()
            };
            desc.RTVFormats[0] = format;
            desc.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                LogicOpEnable: false.into(),
                SrcBlend: D3D12_BLEND_SRC_ALPHA,
                DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D12_BLEND_OP_ADD,
                SrcBlendAlpha: D3D12_BLEND_ONE,
                DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D12_BLEND_OP_ADD,
                LogicOp: D3D12_LOGIC_OP_NOOP,
                RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let pso = match device.CreateGraphicsPipelineState(&desc) {
                Ok(pso) => pso,
                Err(error) => {
                    tracing::warn!(%error, "menu: pipeline state refused");
                    return Err(error);
                }
            };
            Ok(Renderer {
                root,
                pso,
                keep: Vec::new(),
                atlas: None,
                rings: Vec::new(),
                failed: false,
            })
        }
    }

    fn make_atlas(&mut self, host: &Host, list: &ID3D12GraphicsCommandList) -> windows::core::Result<()> {
        let (width, height) = (larp_core::menu::font::ATLAS_W, larp_core::menu::font::ATLAS_H);
        let pixels = larp_core::menu::font::atlas();
        let texture = create_texture(host, width, height, DXGI_FORMAT_R8_UNORM)?;
        let (upload, mapped) = host.upload_buffer(crate::hostmem::Pool::Upload, pixels.len() as u64).ok_or_else(|| {
            windows::core::Error::from(windows::Win32::Foundation::E_OUTOFMEMORY)
        })?;
        // SAFETY: a mapped upload buffer of exactly this size.
        unsafe {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), mapped, pixels.len());
        }
        let heap: ID3D12DescriptorHeap = unsafe {
            host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?
        };
        unsafe {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R8_UNORM,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MipLevels: 1,
                        ..Default::default()
                    },
                },
            };
            host.device.CreateShaderResourceView(
                Some(&texture),
                Some(&desc),
                heap.GetCPUDescriptorHandleForHeapStart(),
            );
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&upload),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: DXGI_FORMAT_R8_UNORM,
                            Width: width,
                            Height: height,
                            Depth: 1,
                            RowPitch: width,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            let cmds = list;
            cmds.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            cmds.ResourceBarrier(&[transition(
                &texture,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            )]);
        }
        self.keep.push(upload);
        self.atlas = Some(Atlas { texture, heap });
        Ok(())
    }

    fn ring(&mut self, host: &Host, slot: usize) -> Option<usize> {
        while self.rings.len() <= slot.min(RINGS - 1) {
            let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::Upload, RING_BYTES as u64)?;
            self.rings.push(Ring {
                buffer,
                data: data.cast(),
                capacity: RING_BYTES,
            });
        }
        Some(slot.min(RINGS - 1))
    }

    fn write_vertices(&mut self, host: &Host, slot: usize, draw: &DrawList) -> Option<usize> {
        let index = self.ring(host, slot)?;
        let needed = draw.quads.len() * 6 * VERTEX_BYTES;
        if needed > self.rings[index].capacity {
            let size = needed.next_power_of_two().max(RING_BYTES) as u64;
            let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::Upload, size)?;
            let old = std::mem::replace(
                &mut self.rings[index],
                Ring {
                    buffer,
                    data: data.cast(),
                    capacity: size as usize,
                },
            );
            self.keep.push(old.buffer);
        }
        let ring = &mut self.rings[index];
        let mut at = ring.data.cast::<Vertex>();
        // SAFETY: the ring has room for every vertex written below.
        unsafe {
            for q in &draw.quads {
                let color = q.color;
                let mode = q.mode;
                let [u0, v0, u1, v1] = q.uv;
                let (x, y, w, h) = (q.rect.x, q.rect.y, q.rect.w, q.rect.h);
                let corners = [
                    (x, y, u0, v0),
                    (x + w, y, u1, v0),
                    (x + w, y + h, u1, v1),
                    (x, y, u0, v0),
                    (x + w, y + h, u1, v1),
                    (x, y + h, u0, v1),
                ];
                for (px, py, pu, pv) in corners {
                    *at = Vertex {
                        x: px,
                        y: py,
                        u: pu,
                        v: pv,
                        r: color[0],
                        g: color[1],
                        b: color[2],
                        a: color[3],
                        mode,
                    };
                    at = at.add(1);
                }
            }
        }
        Some(draw.quads.len() * 6)
    }

    /// Record the pass onto `back`, which is in `COPY_DEST` and is left in
    /// `PRESENT`. `false` means nothing was recorded and the caller must do
    /// its usual transition.
    pub fn record(
        &mut self,
        host: &Host,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        _format: DXGI_FORMAT,
        draw: &DrawList,
        slot: usize,
    ) -> bool {
        if self.failed || draw.quads.is_empty() {
            return false;
        }
        if self.atlas.is_none()
            && let Err(error) = self.make_atlas(host, list)
        {
            tracing::warn!(%error, "menu: no font atlas; menu not drawn");
            self.failed = true;
            return false;
        }
        let Some(count) = self.write_vertices(host, slot, draw) else {
            tracing::warn!("menu: no vertex buffer; menu not drawn");
            self.failed = true;
            return false;
        };
        let atlas = self.atlas.as_ref().expect("made above");
        let ring = &self.rings[slot.min(RINGS - 1)];
        let cmds = list;
        // SAFETY: an open list, live resources, and a target the caller keeps
        // alive until the submission completes.
        unsafe {
            let rtv = host.rtv(0, Some(back), None);
            cmds.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
            )]);
            cmds.OMSetRenderTargets(1, Some(&rtv), false, None);
            cmds.SetDescriptorHeaps(&[Some(atlas.heap.clone())]);
            cmds.SetGraphicsRootSignature(&self.root);
            cmds.SetPipelineState(&self.pso);
            let screen = [width as f32, height as f32];
            cmds.SetGraphicsRoot32BitConstants(0, 2, screen.as_ptr().cast(), 0);
            cmds.SetGraphicsRootDescriptorTable(
                1,
                atlas.heap.GetGPUDescriptorHandleForHeapStart(),
            );
            cmds.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            cmds.IASetVertexBuffers(
                0,
                Some(&[D3D12_VERTEX_BUFFER_VIEW {
                    BufferLocation: ring.buffer.GetGPUVirtualAddress(),
                    SizeInBytes: (count * VERTEX_BYTES) as u32,
                    StrideInBytes: VERTEX_BYTES as u32,
                }]),
            );
            cmds.RSSetViewports(&[D3D12_VIEWPORT {
                Width: width as f32,
                Height: height as f32,
                MaxDepth: 1.0,
                ..Default::default()
            }]);
            cmds.RSSetScissorRects(&[windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: width as i32,
                bottom: height as i32,
            }]);
            cmds.DrawInstanced(count as u32, 1, 0, 0);
            cmds.ResourceBarrier(&[transition(
                back,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            )]);
        }
        true
    }
}

fn create_texture(
    host: &Host,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> windows::core::Result<ID3D12Resource> {
    let mut resource: Option<ID3D12Resource> = None;
    // SAFETY: plain committed resource creation.
    unsafe {
        host.device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Alignment: 0,
                Width: u64::from(width),
                Height: height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_NONE,
            },
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut resource,
        )?;
    }
    resource.ok_or_else(windows::core::Error::empty)
}

/// Build a renderer for `format`.
pub fn make(host: &Host, format: DXGI_FORMAT) -> windows::core::Result<Renderer> {
    Renderer::new(host, format)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pipeline is accepted by the device (no draw, no swap chain).
    #[test]
    fn the_menu_pipeline_is_made() {
        let Some(host) = crate::host::host() else {
            eprintln!("skipping menu pipeline: no D3D12 device");
            return;
        };
        match make(host, DXGI_FORMAT_R8G8B8A8_UNORM) {
            Ok(_) => {}
            Err(error) => panic!("menu pipeline refused: {error}"),
        }
    }
}
