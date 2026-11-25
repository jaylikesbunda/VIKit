/* stream_checks.inc -- pipeline-state stream (device slot 86, +0x2B0) PSO
 * checks (included by test_devicex_proxy.cpp, after logical_checks.inc).
 *
 * Proves, on the RTX 3060 and on WARP:
 *
 *   - a real PC D3D12_PIPELINE_STATE_STREAM_DESC carrying a real ms_6_6 and
 *     ps_6_6 stage is cloned and forwarded unchanged (the caller's buffer is
 *     not written) and creates a PSO;
 *   - a stream whose stage is a shipped container that needs translation is
 *     substituted from the translated-DXIL cache, its ROOT_SIGNATURE
 *     subobject is replaced with the binder's unified Space 0..7 signature,
 *     and the PSO then creates (it would fail against the guest signature,
 *     which does not cover t0 space0 / s1 space0 / u10 space7);
 *   - when the stream names no ROOT_SIGNATURE, one is appended;
 *   - without DEVICEX_FLAG_LOGICAL_HLSL the logical stream is refused by name
 *     (fail closed), never created against the guest signature.
 *
 * The two stages are authored by hand (tests/shaders/stream_ms.hlsl,
 * stream_ps.hlsl), not shipped programs and not translations.
 */

#include "shaders/stream_ms_dxil.h"
#include "shaders/stream_ps_dxil.h"

namespace {

/* The stream descriptor shape the proxy's slot 86 receives. */
struct StreamDesc {
    uint64_t size_in_bytes;
    void* p_stream;
};

/* ID3D12Device::CreatePipelineState(const D3D12_PIPELINE_STATE_STREAM_DESC*,
 * const IID*, void**). */
typedef HRESULT (STDMETHODCALLTYPE* Slot86Fn)(void*, const void*, const GUID*, void**);

/* A byte buffer of 8-byte-aligned pipeline subobjects: the 4-byte type, the
 * payload (at +4 for a 4-byte-aligned payload, +8 for an 8-byte-aligned one),
 * padded to 8 bytes -- exactly CD3DX12_PIPELINE_STATE_STREAM_SUBOBJECT. */
struct StreamBuilder {
    std::vector<unsigned char> bytes;
    template <class T>
    void add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE type, const T& value)
    {
        while (bytes.size() % 8) bytes.push_back(0);
        size_t start = bytes.size();
        size_t data_offset = (alignof(T) > 4) ? 8u : 4u;
        size_t total = (data_offset + sizeof(T) + 7u) & ~(size_t)7u;
        bytes.resize(start + total, 0);
        std::memcpy(bytes.data() + start, &type, 4);
        std::memcpy(bytes.data() + start + data_offset, &value, sizeof(T));
    }
};

/* The same subobjects in the self-describing {u32 tag; u32 size; payload}
 * shape the proxy converts to the PC layout. */
struct SizedStreamBuilder {
    std::vector<unsigned char> bytes;
    template <class T>
    void add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE type, const T& value)
    {
        while (bytes.size() % 8) bytes.push_back(0);
        size_t start = bytes.size();
        uint32_t sub_size = (uint32_t)(8u + sizeof(T));
        size_t total = ((size_t)sub_size + 7u) & ~(size_t)7u;
        bytes.resize(start + total, 0);
        std::memcpy(bytes.data() + start, &type, 4);
        std::memcpy(bytes.data() + start + 4, &sub_size, 4);
        std::memcpy(bytes.data() + start + 8, &value, sizeof(T));
    }
};

/* A root signature that covers exactly the registers the authored pair uses:
 * %images t0 space0, %va_heap u10 space7, %samplers s1 space0. */
ID3D12RootSignature* create_stream_root(ID3D12Device* device, std::string& error)
{
    D3D12_DESCRIPTOR_RANGE ranges[3] = {};
    ranges[0].RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_SRV;
    ranges[0].NumDescriptors = 1;
    ranges[0].BaseShaderRegister = 0;      /* t0 */
    ranges[0].RegisterSpace = 0;
    ranges[1].RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_UAV;
    ranges[1].NumDescriptors = 1;
    ranges[1].BaseShaderRegister = 10;     /* u10 */
    ranges[1].RegisterSpace = 7;
    ranges[2].RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER;
    ranges[2].NumDescriptors = 1;
    ranges[2].BaseShaderRegister = 1;      /* s1 */
    ranges[2].RegisterSpace = 0;

    D3D12_ROOT_PARAMETER params[3] = {};
    for (int i = 0; i < 3; i++) {
        params[i].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[i].DescriptorTable.NumDescriptorRanges = 1;
        params[i].DescriptorTable.pDescriptorRanges = &ranges[i];
        params[i].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    }
    D3D12_ROOT_SIGNATURE_DESC desc = {};
    desc.NumParameters = 3;
    desc.pParameters = params;
    desc.Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;

    ID3DBlob* signature = nullptr;
    ID3DBlob* errors = nullptr;
    HRESULT hr = D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1,
                                             &signature, &errors);
    if (FAILED(hr) || !signature) {
        error = "stream root: D3D12SerializeRootSignature " + hr_text(hr);
        if (errors) errors->Release();
        return nullptr;
    }
    ID3D12RootSignature* root = nullptr;
    hr = device->CreateRootSignature(0, signature->GetBufferPointer(),
                                     signature->GetBufferSize(),
                                     kIID_ID3D12RootSignature, (void**)&root);
    signature->Release();
    if (errors) errors->Release();
    if (FAILED(hr) || !root) {
        error = "stream root: CreateRootSignature " + hr_text(hr);
        return nullptr;
    }
    return root;
}

/* Build a graphics mesh pipeline stream.  `ms`/`ps` are the stage bytecodes;
 * `root` is the ROOT_SIGNATURE payload (nullptr omits the subobject). */
template <class Builder>
std::vector<unsigned char> build_mesh_stream_t(ID3D12RootSignature* root,
                                               const D3D12_SHADER_BYTECODE& ms,
                                               const D3D12_SHADER_BYTECODE& ps)
{
    Builder stream;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, ms);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, ps);
    if (root) stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root);

    D3D12_RASTERIZER_DESC rasterizer = {};
    rasterizer.FillMode = D3D12_FILL_MODE_SOLID;
    rasterizer.CullMode = D3D12_CULL_MODE_NONE;
    rasterizer.DepthClipEnable = TRUE;
    rasterizer.ConservativeRaster = D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, rasterizer);

    D3D12_BLEND_DESC blend = {};
    for (int i = 0; i < 8; i++) {
        blend.RenderTarget[i].SrcBlend = D3D12_BLEND_ONE;
        blend.RenderTarget[i].DestBlend = D3D12_BLEND_ZERO;
        blend.RenderTarget[i].BlendOp = D3D12_BLEND_OP_ADD;
        blend.RenderTarget[i].SrcBlendAlpha = D3D12_BLEND_ONE;
        blend.RenderTarget[i].DestBlendAlpha = D3D12_BLEND_ZERO;
        blend.RenderTarget[i].BlendOpAlpha = D3D12_BLEND_OP_ADD;
        blend.RenderTarget[i].LogicOp = D3D12_LOGIC_OP_NOOP;
        blend.RenderTarget[i].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
    }
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, blend);

    D3D12_DEPTH_STENCIL_DESC depth = {};
    depth.DepthEnable = FALSE;
    depth.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ZERO;
    depth.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, depth);

    D3D12_RT_FORMAT_ARRAY rtv_formats = {};
    rtv_formats.NumRenderTargets = 1;
    rtv_formats.RTFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, rtv_formats);

    DXGI_FORMAT dsv = DXGI_FORMAT_UNKNOWN;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, dsv);
    DXGI_SAMPLE_DESC sample = {1, 0};
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, sample);
    UINT sample_mask = 0xFFFFFFFFu;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, sample_mask);
    UINT node_mask = 0;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_NODE_MASK, node_mask);
    D3D12_PIPELINE_STATE_FLAGS flags = D3D12_PIPELINE_STATE_FLAG_NONE;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_FLAGS, flags);
    D3D12_PRIMITIVE_TOPOLOGY_TYPE topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, topology);
    D3D12_INDEX_BUFFER_STRIP_CUT_VALUE strip = D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE, strip);
    return stream.bytes;
}

std::vector<unsigned char> build_mesh_stream(ID3D12RootSignature* root,
                                             const D3D12_SHADER_BYTECODE& ms,
                                             const D3D12_SHADER_BYTECODE& ps)
{
    return build_mesh_stream_t<StreamBuilder>(root, ms, ps);
}

std::vector<unsigned char> build_mesh_stream_sized(ID3D12RootSignature* root,
                                                   const D3D12_SHADER_BYTECODE& ms,
                                                   const D3D12_SHADER_BYTECODE& ps)
{
    return build_mesh_stream_t<SizedStreamBuilder>(root, ms, ps);
}

HRESULT create_stream_pso(void* proxy, std::vector<unsigned char>& bytes,
                          ID3D12PipelineState** pso)
{
    StreamDesc desc = {};
    desc.size_in_bytes = bytes.size();
    desc.p_stream = bytes.data();
    *pso = nullptr;
    return ((Slot86Fn)slot_of(proxy, 86))(proxy, &desc, &kIID_ID3D12PipelineState,
                                          (void**)pso);
}

} // namespace

static void run_stream_pso_checks(ID3D12Device* device, bool warp)
{
    const char* backend = warp ? "warp" : "rtx";
    std::string error;

    /* Mesh shaders are optional: skip the whole block when the device has no
     * mesh-shader tier rather than report a false failure. */
    {
        D3D12_FEATURE_DATA_D3D12_OPTIONS7 options7 = {};
        if (FAILED(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS7, &options7,
                                               sizeof(options7))) ||
            options7.MeshShaderTier == D3D12_MESH_SHADER_TIER_NOT_SUPPORTED) {
            std::printf("  [skip] stream: the %s adapter has no mesh-shader tier\n", backend);
            return;
        }
    }

    D3D12_SHADER_BYTECODE ms = {kStreamMsDxil, kStreamMsDxilSize};
    D3D12_SHADER_BYTECODE ps = {kStreamPsDxil, kStreamPsDxilSize};

    /* ---- 1. a real PC stream with a covering root signature ------------ */
    ID3D12RootSignature* covering = create_stream_root(device, error);
    check("stream: covering root signature created", covering != nullptr, error);
    if (!covering) return;
    {
        void* proxy = make_proxy(device, DEVICEX_FLAG_IGNORE_ENV);
        check("stream: plain PC proxy created", proxy != nullptr);
        if (proxy) {
            std::vector<unsigned char> stream = build_mesh_stream(covering, ms, ps);
            std::vector<unsigned char> before = stream;
            clear_info(device);
            ID3D12PipelineState* pso = nullptr;
            HRESULT hr = create_stream_pso(proxy, stream, &pso);
            check("stream: a real ms_6_6 + ps_6_6 stream PSO creates (plain PC proxy)",
                  SUCCEEDED(hr) && pso != nullptr, hr_text(hr));
            check("stream: the caller's stream buffer is not written (cloned)",
                  stream == before);
            check("stream: no debug-layer error from the cloned stream",
                  info_errors(device) == 0);
            if (pso) pso->Release();

            /* The same subobjects in the self-describing Xbox shape are
             * converted to the PC layout and create too. */
            std::vector<unsigned char> sized = build_mesh_stream_sized(covering, ms, ps);
            clear_info(device);
            pso = nullptr;
            hr = create_stream_pso(proxy, sized, &pso);
            check("stream: a self-describing stream is converted to the PC layout",
                  SUCCEEDED(hr) && pso != nullptr, hr_text(hr));
            check("stream: no debug-layer error from the converted stream",
                  info_errors(device) == 0);
            if (pso) pso->Release();
            devicex_proxy_destroy(proxy);
        }
    }

    /* ---- 2. a logical module: substitute + swap in the unified signature */
    {
        void* proxy = make_proxy(device,
                                 DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_LOGICAL_HLSL |
                                     DEVICEX_FLAG_IGNORE_ENV);
        check("stream: logical proxy created", proxy != nullptr);
        if (proxy) {
            /* The guest signature does not cover t0 space0 / s1 space0 /
             * u10 space7, so the PSO can only create once the proxy swaps in
             * the binder's signature. */
            ID3D12RootSignature* guest = create_root_signature(device, error);
            check("stream: a deliberately non-covering guest root signature",
                  guest != nullptr, error);
            std::vector<uint8_t> shipped = make_accc_container();
            devicex_dxil_cache_entry entry = {};
            entry.shader_hash = devicex_shader_hash(shipped.data(), shipped.size());
            entry.replacement = kStreamMsDxil;
            entry.replacement_size = kStreamMsDxilSize;
            entry.label = "authored ms_6_6 for the stream checks";
            entry.flags = DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL;
            check("stream: logical cache entry installed",
                  devicex_proxy_set_dxil_cache(proxy, &entry, 1) == 1);

            D3D12_SHADER_BYTECODE shipped_ms = {shipped.data(), shipped.size()};
            std::vector<unsigned char> stream = build_mesh_stream(guest, shipped_ms, ps);
            clear_info(device);
            ID3D12PipelineState* pso = nullptr;
            HRESULT hr = create_stream_pso(proxy, stream, &pso);
            check("stream: the logical stream PSO creates with the unified signature",
                  SUCCEEDED(hr) && pso != nullptr, hr_text(hr));
            {
                uint32_t count = devicex_proxy_pso_count(proxy);
                devicex_pso_record rec = {};
                rec.struct_size = sizeof(rec);
                bool have = count >= 1 && devicex_proxy_pso_get(proxy, count - 1, &rec);
                devicex_stats st = {};
                st.struct_size = sizeof(devicex_stats);
                devicex_proxy_get_stats(proxy, &st);
                check("stream: the PSO record marks the logical root signature",
                      have && rec.logical_hlsl == 1, have ? rec.stage : "");
                check("stream: devicex_stats.logical_psos counts the stream PSO",
                      st.logical_psos >= 1, std::to_string(st.logical_psos));
            }
            check("stream: no debug-layer error from the logical stream",
                  info_errors(device) == 0);
            if (pso) pso->Release();

            /* ---- 3. the stream named no ROOT_SIGNATURE: one is appended -- */
            std::vector<unsigned char> stream_no_root = build_mesh_stream(nullptr, shipped_ms, ps);
            clear_info(device);
            pso = nullptr;
            hr = create_stream_pso(proxy, stream_no_root, &pso);
            check("stream: a stream with no ROOT_SIGNATURE gets one appended",
                  SUCCEEDED(hr) && pso != nullptr, hr_text(hr));
            check("stream: no debug-layer error after the append",
                  info_errors(device) == 0);
            if (pso) pso->Release();
            if (guest) guest->Release();
            devicex_proxy_destroy(proxy);
        }
    }

    /* ---- 4. fail closed without DEVICEX_FLAG_LOGICAL_HLSL -------------- */
    {
        void* proxy = make_proxy(device, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_IGNORE_ENV);
        check("stream: proxy without the logical flag created", proxy != nullptr);
        if (proxy) {
            ID3D12RootSignature* guest = create_root_signature(device, error);
            std::vector<uint8_t> shipped = make_accc_container();
            devicex_dxil_cache_entry entry = {};
            entry.shader_hash = devicex_shader_hash(shipped.data(), shipped.size());
            entry.replacement = kStreamMsDxil;
            entry.replacement_size = kStreamMsDxilSize;
            entry.flags = DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL;
            devicex_proxy_set_dxil_cache(proxy, &entry, 1);
            D3D12_SHADER_BYTECODE shipped_ms = {shipped.data(), shipped.size()};
            std::vector<unsigned char> stream = build_mesh_stream(guest, shipped_ms, ps);
            ID3D12PipelineState* pso = nullptr;
            HRESULT hr = create_stream_pso(proxy, stream, &pso);
            check("stream: a logical stream is refused without the logical flag",
                  hr == E_NOTIMPL && pso == nullptr, hr_text(hr));
            check("stream: the refusal names the missing logical root signature",
                  log_has(proxy, "no logical root signature"));
            if (pso) pso->Release();
            if (guest) guest->Release();
            devicex_proxy_destroy(proxy);
        }
    }

    covering->Release();
}
