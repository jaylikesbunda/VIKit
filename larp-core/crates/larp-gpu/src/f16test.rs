//! Whether the host GPU's own conversions from f32 to f16 give the console's
//! bits, found once on the device before any program is translated: then the
//! translation uses them (`larp_shader::emit::set_host_f16_exact`) in place
//! of building each conversion on the bits, which costs dozens of
//! instructions (a pixel program of the G-buffer has 28 of them, a mesh
//! program 23 for each vertex).
//!
//! D3D lets a conversion to f16 round as the host likes, so nothing is
//! assumed: a compute program (`shaders/selftest/f16_bits.hlsl`, compiled
//! by the build with native 16-bit types) converts every f32 but a NaN with
//! `fptrunc` to a native half and with `f32tof16` and counts where the bits
//! differ from the console's to nearest even and toward zero, as the
//! translation builds them. Only a host with no difference in either gets
//! its own conversions; a NaN keeps its payload by the translation's own
//! code either way. A host without native 16-bit types, without the
//! program, or where any step fails keeps the built conversions. The whole
//! range takes about 70 ms on an RTX 5070.

use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

/// Optional build-embedded `f16_bits.dxil` (preferred over on-disk `selftest/`).
static EMBEDDED: OnceLock<&'static [u8]> = OnceLock::new();

/// Supplies build-embedded `f16_bits.dxil` bytecode for [`probe`].
pub(crate) fn set_embedded(bytes: &'static [u8]) {
    if !bytes.is_empty() {
        let _ = EMBEDDED.set(bytes);
    }
}

/// The self-test's result for the translation, and a line saying it.
pub(crate) fn probe(device: &ID3D12Device) {
    let started = std::time::Instant::now();
    let result = test(device);
    let exact = matches!(result, Ok((0, 0)));
    larp_shader::emit::set_host_f16_exact(exact);
    let ms = started.elapsed().as_secs_f64() * 1e3;
    match result {
        Ok((0, 0)) => tracing::info!(
            ms = format!("{ms:.0}"),
            "f16 conversions: the host's own give the console's bits for every f32 but a NaN; the translation uses them"
        ),
        Ok((nearest, toward_zero)) => tracing::info!(
            nearest,
            toward_zero,
            "f16 conversions: the host's own differ from the console's (inputs that differ, to nearest even and \
             toward zero); the translation builds them"
        ),
        Err(why) => tracing::info!(%why, "f16 conversions: not tested, the translation builds them"),
    }
}

/// The counts of inputs whose bits differ, to nearest even and toward zero.
fn test(device: &ID3D12Device) -> Result<(u32, u32), String> {
    let mut o4 = D3D12_FEATURE_DATA_D3D12_OPTIONS4::default();
    // SAFETY: a plain query into a struct of the asked size.
    unsafe {
        device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS4, (&raw mut o4).cast(), size_of_val(&o4) as u32)
            .map_err(|e| format!("options 4 not known: {e}"))?;
    }
    if !o4.Native16BitShaderOpsSupported.as_bool() {
        return Err("no native 16-bit types".into());
    }
    let owned: Vec<u8>;
    let code: &[u8] = if let Some(embedded) = EMBEDDED.get() {
        embedded
    } else {
        owned = crate::shader_replace::selftest("f16_bits")?;
        &owned
    };
    // SAFETY: plain D3D12 calls with live objects and pointers into live
    // locals; the list is waited for before anything it uses is dropped.
    unsafe { run(device, code) }.map_err(|e| format!("{e}"))
}

const BYTES: u64 = 256;

fn buffer(heap: D3D12_HEAP_TYPE, flags: D3D12_RESOURCE_FLAGS) -> (D3D12_HEAP_PROPERTIES, D3D12_RESOURCE_DESC) {
    (
        D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() },
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Alignment: 0,
            Width: BYTES,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_UNKNOWN,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
        },
    )
}

fn transition(res: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer the barrier never releases.
                pResource: unsafe { std::mem::transmute_copy(res) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

unsafe fn run(device: &ID3D12Device, code: &[u8]) -> windows::core::Result<(u32, u32)> {
    unsafe {
        // b0: the first input of a dispatch; u0: the counts.
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 4 },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let pso: ID3D12PipelineState = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            // SAFETY: a borrowed pointer the description never releases.
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })?;

        // A new committed resource is zeroed: the counts start at 0.
        let mut counts: Option<ID3D12Resource> = None;
        let (heap, desc) = buffer(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut counts)?;
        let counts = counts.ok_or_else(windows::core::Error::empty)?;
        let mut back: Option<ID3D12Resource> = None;
        let (heap, desc) = buffer(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE);
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)?;
        let back = back.ok_or_else(windows::core::Error::empty)?;

        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let alloc: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, &pso)?;
        list.ResourceBarrier(&[transition(&counts, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
        list.SetComputeRootSignature(&root);
        list.SetComputeRootUnorderedAccessView(1, counts.GetGPUVirtualAddress());
        // 16 dispatches of 2^28 inputs: every f32.
        for part in 0..16u32 {
            let range = [part << 28, 0, 0, 0];
            list.SetComputeRoot32BitConstants(0, 4, range.as_ptr().cast(), 0);
            list.Dispatch(1024, 64, 1);
        }
        list.ResourceBarrier(&[transition(&counts, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.CopyBufferRegion(&back, 0, &counts, 0, BYTES);
        list.Close()?;
        queue.ExecuteCommandLists(&[Some(list.cast()?)]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        queue.Signal(&fence, 1)?;
        if fence.GetCompletedValue() < 1 {
            let event = CreateEventW(None, false, false, None)?;
            fence.SetEventOnCompletion(1, event)?;
            WaitForSingleObject(event, INFINITE);
            let _ = windows::Win32::Foundation::CloseHandle(event);
        }
        if fence.GetCompletedValue() == u64::MAX {
            device.GetDeviceRemovedReason()?;
            return Err(windows::core::Error::empty());
        }
        let mut at: *mut std::ffi::c_void = std::ptr::null_mut();
        back.Map(0, None, Some(&mut at))?;
        let read = at.cast::<[u32; 2]>().read_unaligned();
        back.Unmap(0, None);
        Ok((read[0], read[1]))
    }
}
