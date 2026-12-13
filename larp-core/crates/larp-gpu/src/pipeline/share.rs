//! Pipeline content identities and optional sharing, adapted from the
//! soggybiscot fork (GPL-3.0-or-later).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::core::Interface;

use super::host::HostPipeline;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Off,
    Report,
    Verify,
    Live,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let value = std::env::var("LARP_PSO_SHARE").unwrap_or_default();
        let mode = match value.trim() {
            "report" => Mode::Report,
            "verify" => Mode::Verify,
            "1" | "on" => Mode::Live,
            _ => Mode::Off,
        };
        if mode != Mode::Off {
            tracing::info!(?mode, "pipeline content sharing");
            crate::stall::on_exit(report);
            if let Err(error) = std::thread::Builder::new().name("larp-pso-share-report".into()).spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                report();
            }) {
                tracing::warn!(%error, "pipeline sharing report thread unavailable");
            }
        }
        mode
    })
}

pub(crate) fn on() -> bool {
    mode() != Mode::Off
}

pub(crate) struct Content {
    id: [u8; 32],
    bias_free: [u8; 32],
    bytes: Option<Vec<u8>>,
}

struct Writer {
    full: blake3::Hasher,
    free: blake3::Hasher,
    bytes: Option<Vec<u8>>,
}

impl Writer {
    fn new(form: &str, verify: bool) -> Self {
        let mut writer = Self {
            full: blake3::Hasher::new(),
            free: blake3::Hasher::new(),
            bytes: verify.then(Vec::new),
        };
        writer.blob(form.as_bytes());
        writer
    }

    fn put(&mut self, bytes: &[u8]) {
        self.full.update(bytes);
        self.free.update(bytes);
        if let Some(saved) = &mut self.bytes {
            saved.extend_from_slice(bytes);
        }
    }

    fn u32(&mut self, value: u32) {
        self.put(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.u32(value as u32);
    }

    fn blob(&mut self, bytes: &[u8]) {
        self.put(&(bytes.len() as u64).to_le_bytes());
        self.put(bytes);
    }

    fn bias(&mut self, value: u32) {
        let bytes = value.to_le_bytes();
        self.full.update(&bytes);
        self.free.update(&0u32.to_le_bytes());
        if let Some(saved) = &mut self.bytes {
            saved.extend_from_slice(&bytes);
        }
    }

    fn code(&mut self, code: &D3D12_SHADER_BYTECODE) {
        if code.pShaderBytecode.is_null() || code.BytecodeLength == 0 {
            self.blob(&[]);
        } else {
            // SAFETY: the pipeline description owns live shader bytes.
            self.blob(unsafe { std::slice::from_raw_parts(code.pShaderBytecode.cast::<u8>(), code.BytecodeLength) });
        }
    }

    fn blend(&mut self, blend: &D3D12_BLEND_DESC) {
        self.i32(blend.AlphaToCoverageEnable.0);
        self.i32(blend.IndependentBlendEnable.0);
        for target in &blend.RenderTarget {
            for value in [
                target.BlendEnable.0, target.LogicOpEnable.0, target.SrcBlend.0, target.DestBlend.0,
                target.BlendOp.0, target.SrcBlendAlpha.0, target.DestBlendAlpha.0, target.BlendOpAlpha.0,
                target.LogicOp.0,
            ] {
                self.i32(value);
            }
            self.u32(u32::from(target.RenderTargetWriteMask));
        }
    }

    fn raster(&mut self, raster: &D3D12_RASTERIZER_DESC) {
        self.i32(raster.FillMode.0);
        self.i32(raster.CullMode.0);
        self.i32(raster.FrontCounterClockwise.0);
        self.bias(raster.DepthBias as u32);
        self.bias(raster.DepthBiasClamp.to_bits());
        self.bias(raster.SlopeScaledDepthBias.to_bits());
        self.i32(raster.DepthClipEnable.0);
        self.i32(raster.MultisampleEnable.0);
        self.i32(raster.AntialiasedLineEnable.0);
        self.u32(raster.ForcedSampleCount);
        self.i32(raster.ConservativeRaster.0);
    }

    fn face(&mut self, face: &D3D12_DEPTH_STENCILOP_DESC) {
        for value in [face.StencilFailOp.0, face.StencilDepthFailOp.0, face.StencilPassOp.0, face.StencilFunc.0] {
            self.i32(value);
        }
    }

    fn depth(&mut self, depth: &D3D12_DEPTH_STENCIL_DESC, bounds: Option<bool>) {
        self.i32(depth.DepthEnable.0);
        self.i32(depth.DepthWriteMask.0);
        self.i32(depth.DepthFunc.0);
        self.i32(depth.StencilEnable.0);
        self.u32(u32::from(depth.StencilReadMask));
        self.u32(u32::from(depth.StencilWriteMask));
        self.face(&depth.FrontFace);
        self.face(&depth.BackFace);
        self.u32(bounds.map_or(u32::MAX, u32::from));
    }

    fn inputs(&mut self, layout: &D3D12_INPUT_LAYOUT_DESC) {
        if layout.pInputElementDescs.is_null() || layout.NumElements == 0 {
            self.u32(0);
            return;
        }
        self.u32(layout.NumElements);
        // SAFETY: the description owns live input elements and their semantic names.
        let elements = unsafe { std::slice::from_raw_parts(layout.pInputElementDescs, layout.NumElements as usize) };
        for e in elements {
            let name = if e.SemanticName.0.is_null() {
                &[][..]
            } else {
                // SAFETY: semantic names are NUL-terminated for pipeline creation.
                unsafe { std::ffi::CStr::from_ptr(e.SemanticName.0.cast()).to_bytes() }
            };
            self.blob(name);
            self.u32(e.SemanticIndex);
            self.i32(e.Format.0);
            self.u32(e.InputSlot);
            self.u32(e.AlignedByteOffset);
            self.i32(e.InputSlotClass.0);
            self.u32(e.InstanceDataStepRate);
        }
    }

    fn targets(&mut self, count: u32, formats: &[DXGI_FORMAT; 8], dsv: DXGI_FORMAT, samples: &DXGI_SAMPLE_DESC) {
        self.u32(count);
        for format in formats {
            self.i32(format.0);
        }
        self.i32(dsv.0);
        self.u32(samples.Count);
        self.u32(samples.Quality);
    }

    fn done(self) -> Box<Content> {
        MADE.fetch_add(1, Relaxed);
        Box::new(Content {
            id: *self.full.finalize().as_bytes(),
            bias_free: *self.free.finalize().as_bytes(),
            bytes: self.bytes,
        })
    }
}

pub(super) fn compute(root: &[u8], desc: &D3D12_COMPUTE_PIPELINE_STATE_DESC) -> Box<Content> {
    let mut w = Writer::new("compute", mode() == Mode::Verify);
    w.blob(root);
    w.code(&desc.CS);
    w.u32(desc.NodeMask);
    w.i32(desc.Flags.0);
    w.done()
}

pub(super) fn graphics(
    root: &[u8],
    desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    depth1: Option<&D3D12_DEPTH_STENCIL_DESC1>,
) -> Box<Content> {
    let mut w = Writer::new(if depth1.is_some() { "graphics depth1" } else { "graphics" }, mode() == Mode::Verify);
    w.blob(root);
    for code in [&desc.VS, &desc.PS, &desc.DS, &desc.HS, &desc.GS] {
        w.code(code);
    }
    let so = &desc.StreamOutput;
    w.u32(so.NumEntries);
    w.u32(so.NumStrides);
    w.u32(so.RasterizedStream);
    if !so.pSODeclaration.is_null() || !so.pBufferStrides.is_null() {
        w.put(&(so.pSODeclaration as usize as u64).to_le_bytes());
        w.put(&(so.pBufferStrides as usize as u64).to_le_bytes());
    }
    w.blend(&desc.BlendState);
    w.u32(desc.SampleMask);
    w.raster(&desc.RasterizerState);
    if let Some(depth) = depth1 {
        w.depth(&D3D12_DEPTH_STENCIL_DESC {
            DepthEnable: depth.DepthEnable,
            DepthWriteMask: depth.DepthWriteMask,
            DepthFunc: depth.DepthFunc,
            StencilEnable: depth.StencilEnable,
            StencilReadMask: depth.StencilReadMask,
            StencilWriteMask: depth.StencilWriteMask,
            FrontFace: depth.FrontFace,
            BackFace: depth.BackFace,
        }, Some(depth.DepthBoundsTestEnable.as_bool()));
    } else {
        w.depth(&desc.DepthStencilState, None);
    }
    w.inputs(&desc.InputLayout);
    w.i32(desc.IBStripCutValue.0);
    w.i32(desc.PrimitiveTopologyType.0);
    w.targets(desc.NumRenderTargets, &desc.RTVFormats, desc.DSVFormat, &desc.SampleDesc);
    w.u32(desc.NodeMask);
    w.i32(desc.Flags.0);
    w.done()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mesh(
    root: &[u8], ms: &D3D12_SHADER_BYTECODE, ps: &D3D12_SHADER_BYTECODE,
    blend: &D3D12_BLEND_DESC, sample_mask: u32, raster: &D3D12_RASTERIZER_DESC,
    depth: &D3D12_DEPTH_STENCIL_DESC, depth1: Option<bool>, targets: &D3D12_RT_FORMAT_ARRAY,
    dsv: DXGI_FORMAT, samples: &DXGI_SAMPLE_DESC, flags: D3D12_PIPELINE_STATE_FLAGS,
) -> Box<Content> {
    let mut w = Writer::new(if depth1.is_some() { "mesh depth1" } else { "mesh" }, mode() == Mode::Verify);
    w.blob(root);
    w.code(ms);
    w.code(ps);
    w.blend(blend);
    w.u32(sample_mask);
    w.raster(raster);
    w.depth(depth, depth1);
    w.targets(targets.NumRenderTargets, &targets.RTFormats, dsv, samples);
    w.i32(D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE.0);
    w.i32(flags.0);
    w.done()
}

static MADE: AtomicU64 = AtomicU64::new(0);
static KEPT: AtomicU64 = AtomicU64::new(0);
static DISTINCT: AtomicU64 = AtomicU64::new(0);
static WOULD_SHARE: AtomicU64 = AtomicU64::new(0);
static SHARED: AtomicU64 = AtomicU64::new(0);
static COLLISIONS: AtomicU64 = AtomicU64::new(0);
static SWITCHES: AtomicU64 = AtomicU64::new(0);
static FIRST: AtomicU64 = AtomicU64::new(0);
static SAME: AtomicU64 = AtomicU64::new(0);
static BIAS: AtomicU64 = AtomicU64::new(0);
static REAL: AtomicU64 = AtomicU64::new(0);
static UNKNOWN: AtomicU64 = AtomicU64::new(0);
static SKIPS: AtomicU64 = AtomicU64::new(0);

struct PendingSkips(std::cell::Cell<u64>);

impl PendingSkips {
    fn flush(&self) {
        let count = self.0.replace(0);
        if count != 0 {
            SKIPS.fetch_add(count, Relaxed);
        }
    }
}

impl Drop for PendingSkips {
    fn drop(&mut self) {
        self.flush();
    }
}

thread_local! {
    static PENDING_SKIPS: PendingSkips = const { PendingSkips(std::cell::Cell::new(0)) };
}

#[inline]
fn note_skip() {
    if PENDING_SKIPS.try_with(|pending| {
        let count = pending.0.get() + 1;
        pending.0.set(count);
        if count >= 256 {
            pending.flush();
        }
    }).is_err() {
        SKIPS.fetch_add(1, Relaxed);
    }
}

struct Entry {
    pso: ID3D12PipelineState,
    root: ID3D12RootSignature,
    bytes: Option<Vec<u8>>,
}

fn use_kept<P: Clone, R: Clone>(
    first_pso: &P, first_root: &R, first_bytes: &Option<Vec<u8>>,
    pso: &mut P, root: &mut R, bytes: &Option<Vec<u8>>, mode: Mode,
) -> Result<bool, ()> {
    if mode == Mode::Verify && first_bytes != bytes {
        return Err(());
    }
    if mode == Mode::Live {
        *pso = first_pso.clone();
        *root = first_root.clone();
        return Ok(true);
    }
    Ok(false)
}

// SAFETY: D3D12 pipeline and root signature objects are free-threaded.
unsafe impl Send for Entry {}

static CONTENTS: Mutex<Option<HashMap<[u8; 32], Entry>>> = Mutex::new(None);

pub(super) fn kept(pipeline: &mut HostPipeline) {
    let Some(content) = pipeline.content.as_mut() else { return };
    KEPT.fetch_add(1, Relaxed);
    let bytes = content.bytes.take();
    let mut map = CONTENTS.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    match map.entry(content.id) {
        std::collections::hash_map::Entry::Vacant(slot) => {
            DISTINCT.fetch_add(1, Relaxed);
            slot.insert(Entry { pso: pipeline.pso.clone(), root: pipeline.root.clone(), bytes });
        }
        std::collections::hash_map::Entry::Occupied(slot) => {
            WOULD_SHARE.fetch_add(1, Relaxed);
            let entry = slot.get();
            let previous = pipeline.pso.as_raw();
            match use_kept(
                &entry.pso, &entry.root, &entry.bytes,
                &mut pipeline.pso, &mut pipeline.root, &bytes, mode(),
            ) {
                Err(()) => { COLLISIONS.fetch_add(1, Relaxed); }
                Ok(true) => {
                    if pipeline.pso.as_raw() != previous {
                        pipeline.release_shadow_cache_entry();
                    }
                    SHARED.fetch_add(1, Relaxed);
                }
                Ok(false) => {}
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Prev {
    wrapper: usize,
    id: [u8; 32],
    bias_free: [u8; 32],
    known: bool,
}

pub(crate) fn at_set(prev: &mut Prev, current: usize, next: usize, pipeline: &HostPipeline) -> bool {
    let wrapper = std::ptr::from_ref(pipeline) as usize;
    at_set_mode(mode(), prev, current, next, wrapper, || pipeline.content.as_deref())
}

#[inline]
fn at_set_mode<'a>(
    mode: Mode, prev: &mut Prev, current: usize, next: usize, wrapper: usize,
    content: impl FnOnce() -> Option<&'a Content>,
) -> bool {
    if mode == Mode::Live {
        if current == next {
            if prev.wrapper != wrapper && current != 0 {
                note_skip();
                prev.wrapper = wrapper;
                return true;
            }
            return false;
        }
        prev.wrapper = wrapper;
        return false;
    }
    if current == next {
        if prev.wrapper != wrapper && current != 0 {
            SKIPS.fetch_add(1, Relaxed);
            prev.wrapper = wrapper;
            return true;
        }
        return false;
    }
    SWITCHES.fetch_add(1, Relaxed);
    if current == 0 {
        FIRST.fetch_add(1, Relaxed);
    }
    if let Some(content) = content() {
        if current != 0 && prev.known {
            if prev.id == content.id { SAME.fetch_add(1, Relaxed); }
            else if prev.bias_free == content.bias_free { BIAS.fetch_add(1, Relaxed); }
            else { REAL.fetch_add(1, Relaxed); }
        } else if current != 0 {
            UNKNOWN.fetch_add(1, Relaxed);
        }
        *prev = Prev { wrapper, id: content.id, bias_free: content.bias_free, known: true };
    } else {
        if current != 0 { UNKNOWN.fetch_add(1, Relaxed); }
        *prev = Prev { wrapper, ..Prev::default() };
    }
    false
}

fn report() {
    let _ = PENDING_SKIPS.try_with(PendingSkips::flush);
    tracing::info!(
        made = MADE.load(Relaxed), kept = KEPT.load(Relaxed), distinct = DISTINCT.load(Relaxed),
        would_share = WOULD_SHARE.load(Relaxed), shared = SHARED.load(Relaxed),
        content_key_collides = COLLISIONS.load(Relaxed), switches = SWITCHES.load(Relaxed),
        first = FIRST.load(Relaxed), same = SAME.load(Relaxed), bias_only = BIAS.load(Relaxed),
        real = REAL.load(Relaxed), unknown = UNKNOWN.load(Relaxed), shared_skips = SKIPS.load(Relaxed),
        "pipeline content summary"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_skip_avoids_content_and_report_counts_immediately() {
        let mut prev = Prev::default();
        let no_content = || -> Option<&Content> { panic!("live mode must not inspect content") };
        assert!(!at_set_mode(Mode::Live, &mut prev, 0, 10, 1, no_content));
        assert_eq!(prev.wrapper, 1);
        assert!(at_set_mode(Mode::Live, &mut prev, 10, 10, 2, no_content));
        assert_eq!(prev.wrapper, 2);
        assert!(!at_set_mode(Mode::Live, &mut prev, 10, 10, 2, no_content));
        assert!(!at_set_mode(Mode::Live, &mut prev, 0, 0, 3, no_content));
        assert_eq!(prev.wrapper, 2);

        let content = Writer::new("test", true).done();
        let mut prev = Prev::default();
        assert!(!at_set_mode(Mode::Report, &mut prev, 0, 10, 1, || Some(&content)));
        assert!(prev.known);
        assert_eq!(prev.id, content.id);
        let before = SKIPS.load(Relaxed);
        assert!(at_set_mode(Mode::Report, &mut prev, 10, 10, 2, || Some(&content)));
        assert_eq!(SKIPS.load(Relaxed), before + 1);
        assert_eq!(prev.wrapper, 2);
    }

    #[test]
    fn same_contents_and_bias_only() {
        let make = |bias| {
            let mut w = Writer::new("test", true);
            w.blob(b"root");
            w.raster(&D3D12_RASTERIZER_DESC { DepthBias: bias, ..Default::default() });
            w.done()
        };
        let a = make(1);
        let same = make(1);
        let different_bias = make(2);
        assert_eq!(a.id, same.id);
        assert_eq!(a.bytes, same.bytes);
        assert_ne!(a.id, different_bias.id);
        assert_eq!(a.bias_free, different_bias.bias_free);
    }

    #[test]
    fn compute_identity_includes_root_and_shader() {
        let mut w = Writer::new("compute", true);
        w.blob(b"a");
        w.blob(b"b");
        let a = w.done();
        let mut w = Writer::new("compute", true);
        w.blob(b"ab");
        w.blob(b"");
        assert_ne!(a.id, w.done().id);
    }

    #[test]
    fn kept_objects_share_only_in_live_mode() {
        use std::sync::Arc;
        let first_pso = Arc::new(1);
        let first_root = Arc::new(2);
        let mut next_pso = Arc::new(3);
        let mut next_root = Arc::new(4);
        assert_eq!(use_kept(&first_pso, &first_root, &None, &mut next_pso, &mut next_root, &None, Mode::Report), Ok(false));
        assert!(!Arc::ptr_eq(&first_pso, &next_pso));
        assert_eq!(use_kept(&first_pso, &first_root, &None, &mut next_pso, &mut next_root, &None, Mode::Live), Ok(true));
        assert!(Arc::ptr_eq(&first_pso, &next_pso));
        assert!(Arc::ptr_eq(&first_root, &next_root));
        assert_eq!(use_kept(&first_pso, &first_root, &Some(vec![1]), &mut next_pso, &mut next_root, &Some(vec![2]), Mode::Verify), Err(()));
    }

    #[test]
    fn mesh_pipeline_flags_are_part_of_identity() {
        let code = D3D12_SHADER_BYTECODE::default();
        let blend = D3D12_BLEND_DESC::default();
        let raster = D3D12_RASTERIZER_DESC::default();
        let depth = D3D12_DEPTH_STENCIL_DESC::default();
        let targets = D3D12_RT_FORMAT_ARRAY::default();
        let samples = DXGI_SAMPLE_DESC::default();
        let make = |flags| mesh(
            b"root", &code, &code, &blend, 0, &raster, &depth, None,
            &targets, DXGI_FORMAT(0), &samples, flags,
        );
        assert_ne!(make(D3D12_PIPELINE_STATE_FLAG_NONE).id, make(D3D12_PIPELINE_STATE_FLAG_DYNAMIC_DEPTH_BIAS).id);
    }

    #[test]
    #[ignore = "requires a D3D12 device and LARP_PSO_SHARE=1"]
    fn kept_shares_real_driver_objects() {
        assert_eq!(mode(), Mode::Live);
        let host = crate::host::host().expect("D3D12 device");
        let device = &host.device;
        let first_root = crate::host::root_signature_from_params(device, &[]).expect("first root signature");
        let second_root = crate::host::root_signature_from_params(device, &[]).expect("second root signature");
        let code = crate::host::compile(
            "[numthreads(1, 1, 1)] void main() {}",
            windows::core::s!("main"),
            windows::core::s!("cs_5_1"),
        ).expect("compute shader");
        let create = |root: &ID3D12RootSignature| {
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                // SAFETY: the borrowed root signature and shader bytes remain live through the call.
                pRootSignature: unsafe { std::mem::transmute_copy(root) },
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            };
            // SAFETY: the description names a live root signature and compiled shader.
            unsafe { device.CreateComputePipelineState(&desc) }.expect("compute PSO")
        };
        let content = || {
            let mut w = Writer::new("driver object test", false);
            w.blob(&code);
            w.done()
        };
        let mut first = HostPipeline::share_test_pipeline(create(&first_root), first_root, content());
        let mut second = HostPipeline::share_test_pipeline(create(&second_root), second_root, content());
        kept(&mut first);
        kept(&mut second);
        assert_eq!(first.pso.as_raw(), second.pso.as_raw());
        assert_eq!(first.root.as_raw(), second.root.as_raw());
    }
}
