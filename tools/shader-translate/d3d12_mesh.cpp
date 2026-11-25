// d3d12_mesh.cpp - headless D3D12 mesh-shader PSO runner.
//
// Creates a real mesh pipeline state (MS + PS + mesh output signature) on the
// selected adapter (RTX 3060 by default, WARP with --warp), with the D3D12
// Debug Layer enabled when d3d12SDKLayers.dll is present, and optionally
// executes one DispatchMesh(1,1,1) to prove the PSO is usable.
//
//   d3d12_mesh.exe <ms.cso> <ps.cso> [--mesh-sig <blob>] [--warp]
//                  [--no-debug] [--no-dispatch] [--json <out.json>]
//
// The mesh output signature defaults to the OSG1 part of the MS container
// (the serialized D3D12 signature: element count, header, 32-byte elements,
// semantic-name strings).  A PSO pass here means the driver and the Debug
// Layer accepted the mesh pipeline; it is not a draw/readback or an image.
//
// Root signature: by default the runner declares the logical-HLSL descriptor
// tables (see kLogicalSpaces below) so a `--logical-hlsl` MS/PS that binds
// unbounded resource arrays in spaces 0..18, and the bounded buffers
// %desc_map t2 / %va_map t9 / %va_heap u10 / %user_data u11 in space 7, can
// create a PSO.  --no-logical-tables restores the old CBV-only signature.
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#ifdef DEVICEX_MESH_BINDER_TEST
// --binder-append / --binder-replace: create the logical Space 0..8 binder on
// the selected device and route the PSO stream through
// devicex_logical_stream_desc (PSO validation only; requires --no-dispatch).
#include "devicex/devicex_logical.h"
#endif

template <class T> static void release(T*& pointer) {
    if (pointer) { pointer->Release(); pointer = nullptr; }
}

static bool read_file(const char* path, std::vector<unsigned char>& out) {
    FILE* file = std::fopen(path, "rb");
    if (!file) return false;
    std::fseek(file, 0, SEEK_END);
    long size = std::ftell(file);
    std::fseek(file, 0, SEEK_SET);
    if (size <= 0) { std::fclose(file); return false; }
    out.resize((size_t)size);
    bool ok = std::fread(out.data(), 1, out.size(), file) == out.size();
    std::fclose(file);
    return ok;
}

static std::string hex(uint32_t value) {
    char text[16];
    std::snprintf(text, sizeof(text), "0x%08x", value);
    return text;
}

// Extract the OSG1 (output signature) part of a DXBC container.  For a mesh
// shader this is the serialized mesh output signature.
static bool extract_osg1(const std::vector<unsigned char>& cso,
                         std::vector<unsigned char>& out) {
    if (cso.size() < 32 || std::memcmp(cso.data(), "DXBC", 4)) return false;
    uint32_t count = 0;
    std::memcpy(&count, cso.data() + 28, 4);
    if (!count || count > 64 || 32 + (size_t)count * 4 > cso.size()) return false;
    for (uint32_t i = 0; i < count; i++) {
        uint32_t offset = 0;
        std::memcpy(&offset, cso.data() + 32 + i * 4, 4);
        if ((size_t)offset + 8 > cso.size()) continue;
        if (std::memcmp(cso.data() + offset, "OSG1", 4)) continue;
        uint32_t length = 0;
        std::memcpy(&length, cso.data() + offset + 4, 4);
        if ((size_t)offset + 8 + length > cso.size()) return false;
        out.assign(cso.begin() + offset + 8, cso.begin() + offset + 8 + length);
        return true;
    }
    return false;
}

// A byte buffer of 8-byte-aligned pipeline subobjects: 4-byte type, 4 bytes
// of padding, then the value.
struct StreamBuilder {
    std::vector<unsigned char> bytes;
    // A subobject is the natural struct layout { Type; T Data; } with the
    // whole record 8-byte aligned: Data sits at +4 for 4-byte-aligned T and
    // at +8 for 8-byte-aligned T, and the record is padded up to 8 bytes.
    template <class T>
    void add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE type, const T& value) {
        while (bytes.size() % 8) bytes.push_back(0);
        size_t start = bytes.size();
        size_t data_offset = (alignof(T) > 4) ? 8u : 4u;
        size_t total = (data_offset + sizeof(T) + 7u) & ~(size_t)7u;
        bytes.resize(start + total, 0);
        std::memcpy(bytes.data() + start, &type, 4);
        std::memcpy(bytes.data() + start + data_offset, &value, sizeof(T));
    }
};

struct MessageLog {
    uint32_t errors = 0;
    uint32_t warnings = 0;
    uint32_t info = 0;
    std::vector<std::string> first_errors;
    std::vector<std::string> first_warnings;
};

static void drain_messages(ID3D12InfoQueue* queue, MessageLog& log,
                           bool collect) {
    if (!queue) return;
    UINT64 count = queue->GetNumStoredMessages();
    for (UINT64 i = 0; i < count; i++) {
        SIZE_T length = 0;
        if (queue->GetMessage(i, nullptr, &length) != S_OK || !length) continue;
        std::vector<unsigned char> storage(length);
        D3D12_MESSAGE* message = (D3D12_MESSAGE*)storage.data();
        if (queue->GetMessage(i, message, &length) != S_OK) continue;
        if (message->Severity == D3D12_MESSAGE_SEVERITY_ERROR ||
            message->Severity == D3D12_MESSAGE_SEVERITY_CORRUPTION) {
            log.errors++;
            if (collect && log.first_errors.size() < 8 && message->pDescription)
                log.first_errors.push_back(std::string(message->pDescription,
                                                       message->DescriptionByteLength));
        } else if (message->Severity == D3D12_MESSAGE_SEVERITY_WARNING) {
            log.warnings++;
            if (collect && log.first_warnings.size() < 8 && message->pDescription)
                log.first_warnings.push_back(std::string(message->pDescription,
                                                         message->DescriptionByteLength));
        } else {
            log.info++;
        }
    }
    queue->ClearStoredMessages();
}

static std::string json_escape(const std::string& text) {
    std::string out;
    for (char c : text) {
        if (c == '"' || c == '\\') { out.push_back('\\'); out.push_back(c); }
        else if (c == '\n') out += "\\n";
        else if (c == '\r') out += "\\r";
        else if ((unsigned char)c < 0x20) out.push_back(' ');
        else out.push_back(c);
    }
    return out;
}

// Logical-HLSL descriptor-table root signature.  A --logical-hlsl module binds
// unbounded resource arrays in dedicated spaces (0 image/sampler arrays, 1..5
// the other image arrays, 6 then 8..18 the storage-view arrays, 7 the bounded
// buffers), so every space a shader can use needs a covering range.  One SRV, one
// UAV and one CBV range per space cover registers 0..31 of each class, including
// space 7's t2 (desc_map) / t9 (va_map) / u10 (va_heap) / u11 (user_data) and the
// SPIRV_Cross_NumWorkgroups cbuffer SPIRV-Cross emits for gl_NumWorkGroups (b0,
// space 0).  The ranges are bounded because D3D12 refuses to append a range after
// an unbounded one ("Cannot append range with implicit lower bound after an
// unbounded range").  Samplers live in the SAMPLER heap, so they get their own
// table (space 0, s0.. unbounded).  57 ranges (58 DWORDs) + sampler table (2) =
// 60 DWORDs, inside D3D12's 64-DWORD root-signature budget.
static const UINT kLogicalSpaces = 19;       // register spaces 0..18
static const UINT kLogicalRegisters = 32;    // registers covered per class/space
static const UINT kUnbounded = 0xFFFFFFFFu;  // D3D12 unbounded descriptor range

struct LogicalTables {
    std::vector<D3D12_DESCRIPTOR_RANGE> resources;  // SRV+UAV+CBV per space
    std::vector<D3D12_DESCRIPTOR_RANGE> samplers;
    D3D12_ROOT_PARAMETER resource_param = {};
    D3D12_ROOT_PARAMETER sampler_param = {};

    // Fills the two root parameters; call only after this object is complete so
    // the pointers it stores stay valid through serialization.  include_cbv is
    // false when the caller supplies explicit --cbv parameters: a register must
    // map to exactly one root parameter, so a logical CBV range covering b0..b31
    // would collide with an explicit CBV at, say, b21.
    void build(bool include_cbv = true) {
        resources.clear();
        for (UINT space = 0; space < kLogicalSpaces; space++) {
            UINT offset = 3 * kLogicalRegisters * space;
            resources.push_back({D3D12_DESCRIPTOR_RANGE_TYPE_SRV, kLogicalRegisters, 0,
                                 space, offset});
            resources.push_back({D3D12_DESCRIPTOR_RANGE_TYPE_UAV, kLogicalRegisters, 0,
                                 space, offset + kLogicalRegisters});
            if (include_cbv)
                resources.push_back({D3D12_DESCRIPTOR_RANGE_TYPE_CBV, kLogicalRegisters, 0,
                                     space, offset + 2 * kLogicalRegisters});
        }
        samplers.assign(1, {D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER, kUnbounded, 0, 0, 0});
        resource_param = {};
        resource_param.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        resource_param.DescriptorTable.NumDescriptorRanges = (UINT)resources.size();
        resource_param.DescriptorTable.pDescriptorRanges = resources.data();
        resource_param.ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        sampler_param = {};
        sampler_param.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        sampler_param.DescriptorTable.NumDescriptorRanges = (UINT)samplers.size();
        sampler_param.DescriptorTable.pDescriptorRanges = samplers.data();
        sampler_param.ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    }
};

int main(int argc, char** argv) {
    if (argc < 3) {
#ifdef DEVICEX_MESH_BINDER_TEST
        std::printf("usage: d3d12_mesh <ms.cso> <ps.cso> [--mesh-sig <blob>] "
                    "[--warp] [--no-debug] [--no-dispatch] [--json <out>] "
                    "[--binder-append|--binder-replace]\n");
#else
        std::printf("usage: d3d12_mesh <ms.cso> <ps.cso> [--mesh-sig <blob>] "
                    "[--warp] [--no-debug] [--no-dispatch] [--json <out>]\n");
#endif
        return 2;
    }
    const char* ms_path = argv[1];
    const char* ps_path = argv[2];
    const char* sig_path = nullptr;
    const char* json_path = nullptr;
    struct Cbv { UINT reg, space; };
    std::vector<Cbv> cbvs;
    bool warp = false, debug_layer = true, dispatch = true, logical_tables = true;
#ifdef DEVICEX_MESH_BINDER_TEST
    int binder_mode = 0;    // 1 = append binder root, 2 = replace the stream's
#endif
    for (int i = 3; i < argc; i++) {
        if (!std::strcmp(argv[i], "--mesh-sig") && i + 1 < argc) sig_path = argv[++i];
        else if (!std::strcmp(argv[i], "--json") && i + 1 < argc) json_path = argv[++i];
        else if (!std::strcmp(argv[i], "--cbv") && i + 2 < argc) {
            Cbv cbv = {(UINT)std::atoi(argv[i + 1]), (UINT)std::atoi(argv[i + 2])};
            cbvs.push_back(cbv);
            i += 2;
        }
        else if (!std::strcmp(argv[i], "--warp")) warp = true;
        else if (!std::strcmp(argv[i], "--no-debug")) debug_layer = false;
        else if (!std::strcmp(argv[i], "--no-dispatch")) dispatch = false;
        else if (!std::strcmp(argv[i], "--no-logical-tables")) logical_tables = false;
#ifdef DEVICEX_MESH_BINDER_TEST
        else if (!std::strcmp(argv[i], "--binder-append")) {
            if (binder_mode) { std::printf("--binder-append/--binder-replace are exclusive\n"); return 2; }
            binder_mode = 1;
        }
        else if (!std::strcmp(argv[i], "--binder-replace")) {
            if (binder_mode) { std::printf("--binder-append/--binder-replace are exclusive\n"); return 2; }
            binder_mode = 2;
        }
#endif
        else { std::printf("unknown argument %s\n", argv[i]); return 2; }
    }
#ifdef DEVICEX_MESH_BINDER_TEST
    if (binder_mode && dispatch) {
        std::printf("--binder-append/--binder-replace require --no-dispatch\n");
        return 2;
    }
#endif

    std::vector<unsigned char> ms, ps, sig;
    if (!read_file(ms_path, ms)) { std::printf("cannot read %s\n", ms_path); return 2; }
    if (!read_file(ps_path, ps)) { std::printf("cannot read %s\n", ps_path); return 2; }
    if (sig_path) {
        if (!read_file(sig_path, sig)) {
            std::printf("cannot read mesh signature %s\n", sig_path);
            return 2;
        }
    } else if (!extract_osg1(ms, sig)) {
        std::printf("the MS container has no OSG1 part and no --mesh-sig was given\n");
        return 2;
    }

    ID3D12Debug* debug = nullptr;
    bool debug_enabled = false;
    if (debug_layer) {
        if (SUCCEEDED(D3D12GetDebugInterface(IID_PPV_ARGS(&debug)))) {
            debug->EnableDebugLayer();
            debug_enabled = true;
            debug->Release();
        }
    }

    IDXGIFactory6* factory = nullptr;
    if (FAILED(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)))) {
        std::printf("CreateDXGIFactory2 failed\n");
        return 3;
    }
    IDXGIAdapter1* adapter = nullptr;
    std::string adapter_name = "WARP";
    if (!warp) {
        for (UINT i = 0; factory->EnumAdapters1(i, &adapter) != DXGI_ERROR_NOT_FOUND; i++) {
            DXGI_ADAPTER_DESC1 desc;
            if (FAILED(adapter->GetDesc1(&desc))) continue;
            if (!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) {
                char name[256];
                WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, name,
                                    sizeof(name), nullptr, nullptr);
                adapter_name = name;
                break;
            }
            adapter->Release();
            adapter = nullptr;
        }
    } else {
        IDXGIFactory4* f4 = nullptr;
        if (SUCCEEDED(factory->QueryInterface(IID_PPV_ARGS(&f4)))) {
            f4->EnumWarpAdapter(IID_PPV_ARGS(&adapter));   // NULL on failure
            f4->Release();
        }
        if (!adapter) {
            std::fprintf(stderr, "EnumWarpAdapter failed; refusing to use the default adapter\n");
            release(factory);
            return 3;
        }
    }
    ID3D12Device* device = nullptr;
    HRESULT hr = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0,
                                   IID_PPV_ARGS(&device));
    if (FAILED(hr)) {
        std::printf("D3D12CreateDevice failed %s\n", hex((uint32_t)hr).c_str());
        release(factory);
        release(adapter);
        return 3;
    }
    ID3D12InfoQueue* info_queue = nullptr;
    if (debug_enabled) device->QueryInterface(IID_PPV_ARGS(&info_queue));
    MessageLog log;
    if (info_queue) {
        info_queue->SetBreakOnSeverity(D3D12_MESSAGE_SEVERITY_CORRUPTION, FALSE);
        info_queue->SetBreakOnSeverity(D3D12_MESSAGE_SEVERITY_ERROR, FALSE);
        drain_messages(info_queue, log, false);
    }

    D3D12_FEATURE_DATA_D3D12_OPTIONS7 options7 = {};
    HRESULT options_hr = device->CheckFeatureSupport(
        D3D12_FEATURE_D3D12_OPTIONS7, &options7, sizeof(options7));
    bool mesh_tier = SUCCEEDED(options_hr) &&
        options7.MeshShaderTier != D3D12_MESH_SHADER_TIER_NOT_SUPPORTED;

    // Root signature: the shape-lowered MS binds nothing; --cbv adds one root
    // CBV per supplied (register, space) so a translated PS that reads a CBV
    // can be used without a descriptor heap.  The logical-HLSL descriptor
    // tables (SRV/UAV per space, plus a sampler table) are appended after the
    // CBV parameters so a --logical-hlsl MS/PS creates a PSO; the CBV slot
    // indices, if a caller tracks them, do not shift.
    LogicalTables tables;
    std::vector<D3D12_ROOT_PARAMETER> root_params;
    root_params.resize(cbvs.size());
    for (size_t i = 0; i < cbvs.size(); i++) {
        root_params[i] = {};
        root_params[i].ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
        root_params[i].Descriptor.ShaderRegister = cbvs[i].reg;
        root_params[i].Descriptor.RegisterSpace = cbvs[i].space;
        root_params[i].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    }
    if (logical_tables) {
        tables.build(cbvs.empty());     // no CBV ranges when explicit CBVs exist
        root_params.push_back(tables.resource_param);
        root_params.push_back(tables.sampler_param);
    }
    D3D12_ROOT_SIGNATURE_DESC rs_desc = {};
    rs_desc.NumParameters = (UINT)root_params.size();
    rs_desc.pParameters = root_params.empty() ? nullptr : root_params.data();
    rs_desc.Flags = D3D12_ROOT_SIGNATURE_FLAG_NONE;
    ID3DBlob* rs_blob = nullptr;
    ID3DBlob* rs_error = nullptr;
    hr = D3D12SerializeRootSignature(&rs_desc, D3D_ROOT_SIGNATURE_VERSION_1,
                                     &rs_blob, &rs_error);
    ID3D12RootSignature* root = nullptr;
    if (FAILED(hr)) {
        std::printf("D3D12SerializeRootSignature failed %s\n", hex((uint32_t)hr).c_str());
        return 4;
    }
    hr = device->CreateRootSignature(0, rs_blob->GetBufferPointer(),
                                     rs_blob->GetBufferSize(),
                                     IID_PPV_ARGS(&root));
    release(rs_blob);
    release(rs_error);
    if (FAILED(hr)) {
        std::printf("CreateRootSignature failed %s\n", hex((uint32_t)hr).c_str());
        return 4;
    }

    D3D12_SHADER_BYTECODE ms_code = {ms.data(), ms.size()};
    D3D12_SHADER_BYTECODE ps_code = {ps.data(), ps.size()};
    D3D12_SHADER_BYTECODE as_code = {nullptr, 0};
    D3D12_RASTERIZER_DESC rasterizer = {};
    rasterizer.FillMode = D3D12_FILL_MODE_SOLID;
    rasterizer.CullMode = D3D12_CULL_MODE_NONE;
    rasterizer.FrontCounterClockwise = FALSE;
    rasterizer.DepthClipEnable = TRUE;
    rasterizer.MultisampleEnable = FALSE;
    rasterizer.AntialiasedLineEnable = FALSE;
    rasterizer.ConservativeRaster = D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF;
    D3D12_BLEND_DESC blend = {};
    blend.AlphaToCoverageEnable = FALSE;
    blend.IndependentBlendEnable = FALSE;
    for (int i = 0; i < 8; i++) {
        blend.RenderTarget[i].BlendEnable = FALSE;
        blend.RenderTarget[i].LogicOpEnable = FALSE;
        blend.RenderTarget[i].SrcBlend = D3D12_BLEND_ONE;
        blend.RenderTarget[i].DestBlend = D3D12_BLEND_ZERO;
        blend.RenderTarget[i].BlendOp = D3D12_BLEND_OP_ADD;
        blend.RenderTarget[i].SrcBlendAlpha = D3D12_BLEND_ONE;
        blend.RenderTarget[i].DestBlendAlpha = D3D12_BLEND_ZERO;
        blend.RenderTarget[i].BlendOpAlpha = D3D12_BLEND_OP_ADD;
        blend.RenderTarget[i].LogicOp = D3D12_LOGIC_OP_NOOP;
        blend.RenderTarget[i].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
    }
    D3D12_DEPTH_STENCIL_DESC depth = {};
    depth.DepthEnable = FALSE;
    depth.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ZERO;
    depth.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS;
    depth.StencilEnable = FALSE;
    DXGI_FORMAT rtv = DXGI_FORMAT_R8G8B8A8_UNORM;
    DXGI_SAMPLE_DESC sample = {1, 0};
    UINT sample_mask = 0xFFFFFFFFu;
    UINT node_mask = 0;
    D3D12_PIPELINE_STATE_FLAGS flags = D3D12_PIPELINE_STATE_FLAG_NONE;
    D3D12_PRIMITIVE_TOPOLOGY_TYPE topology = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    D3D12_RT_FORMAT_ARRAY rtv_formats = {};
    rtv_formats.NumRenderTargets = 1;
    rtv_formats.RTFormats[0] = rtv;
    D3D12_INDEX_BUFFER_STRIP_CUT_VALUE strip = D3D12_INDEX_BUFFER_STRIP_CUT_VALUE_DISABLED;

    StreamBuilder stream;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, ms_code);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, ps_code);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS, as_code);
#ifdef DEVICEX_MESH_BINDER_TEST
    // Append mode omits the ROOT_SIGNATURE subobject so
    // devicex_logical_stream_desc must append the binder's; replace mode keeps
    // the runner's own so the patch visibly swaps the pointer.
    if (binder_mode != 1)
#endif
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, rasterizer);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, blend);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, depth);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, rtv_formats);
    DXGI_FORMAT dsv = DXGI_FORMAT_UNKNOWN;
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, dsv);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, sample);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, sample_mask);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_NODE_MASK, node_mask);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_FLAGS, flags);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, topology);
    stream.add(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE, strip);

    D3D12_PIPELINE_STATE_STREAM_DESC stream_desc = {};
    stream_desc.SizeInBytes = stream.bytes.size();
    stream_desc.pPipelineStateSubobjectStream = stream.bytes.data();
    ID3D12PipelineState* pso = nullptr;
    ID3D12Device2* device2 = nullptr;
    hr = device->QueryInterface(IID_PPV_ARGS(&device2));
    if (info_queue) info_queue->ClearStoredMessages();
#ifdef DEVICEX_MESH_BINDER_TEST
    devicex_logical_binder* binder = nullptr;
    void* patched = nullptr;
    if (binder_mode) {
        auto bail = [&](const char* msg) -> int {
            std::printf("binder: %s\n", msg);
            if (patched) devicex_logical_stream_desc_free(patched);
            if (binder) devicex_logical_destroy(binder);
            release(device2); release(root); release(info_queue);
            release(device); release(adapter); release(factory);
            return 13;
        };
        devicex_logical_desc ldesc = {};
        ldesc.struct_size = sizeof(ldesc);
        ldesc.va_map_bytes = 4 + 16 * 16;
        ldesc.va_heap_bytes = 40u << 20;
        if (FAILED(devicex_logical_create(device, &ldesc, &binder)) || !binder)
            return bail("devicex_logical_create failed");

        const uint32_t heap_default = devicex_logical_default_va_heap_bytes(device);
        uint32_t heap_expect = warp ? DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES
                                    : DEVICEX_LOGICAL_VA_HEAP_DEFAULT_BYTES;
        {
            char small_env[2] = {};
            if (GetEnvironmentVariableA("DEVICEX_LOGICAL_SMALL_VA_HEAP", small_env,
                                        sizeof(small_env)) == 1 && small_env[0] == '1')
                heap_expect = DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES;
        }
        std::printf("binder: mode=%s default-va-heap=%u MiB\n",
                    binder_mode == 1 ? "append" : "replace", heap_default >> 20);
        if (heap_default != heap_expect)
            return bail("default %va_heap bytes mismatch");

        devicex_logical_stats st = {};
        st.struct_size = sizeof(st);
        st.version = DEVICEX_LOGICAL_STATS_VERSION;
        if (!devicex_logical_get_stats(binder, &st))
            return bail("devicex_logical_get_stats failed");
        if (st.root_parameters != 12u || st.unbounded_ranges != 9u)
            return bail("root signature stats mismatch (want 12 parameters / 9 unbounded)");

        unsigned warnings = 0;
        devicex_logical_set_warn_sink(
            binder,
            [](void* user, const char* event, const char*) {
                if (!std::strcmp(event, "logical.va_map.bucket_full"))
                    ++*static_cast<unsigned*>(user);
            },
            &warnings);
        for (uint32_t i = 0; i < 10; ++i) {
            const devicex_logical_va_range r = {
                (0x100ull + i * 16ull) << DEVICEX_LOGICAL_PAGE_SHIFT, 1};
            if (devicex_logical_va_publish(binder, &r, 1) != (i < 8 ? 1 : -1))
                return bail("va_publish witness mismatch");
        }
        if (warnings != 1u)
            return bail("expected exactly one logical.va_map.bucket_full warning");

        char why[128];
        const uint32_t raw_regular[4] = {0, 0, 0, 0};
        const uint32_t raw_compare[4] = {1u << 12, 0, 0, 0};
        if (devicex_logical_publish_sdesc(binder, 0, 1, raw_regular,
                                          why, sizeof(why)) != 1)
            return bail(why[0] ? why : "publish_sdesc space0 failed");
        if (devicex_logical_publish_sdesc(binder, DEVICEX_LOGICAL_COMPARISON_SAMPLER_SPACE, 2,
                                          raw_compare, why, sizeof(why)) != 2)
            return bail(why[0] ? why : "publish_sdesc space8 failed");

        if (FAILED(devicex_logical_stream_desc(binder, nullptr, &stream_desc,
                                               &patched)) || !patched)
            return bail("devicex_logical_stream_desc failed");
        const SIZE_T want_size = stream_desc.SizeInBytes + (binder_mode == 1 ? 16u : 0u);
        if (((const D3D12_PIPELINE_STATE_STREAM_DESC*)patched)->SizeInBytes != want_size)
            return bail("patched stream size mismatch");
        std::printf("binder: stream patched %zu -> %llu bytes\n",
                    stream_desc.SizeInBytes,
                    (unsigned long long)((const D3D12_PIPELINE_STATE_STREAM_DESC*)patched)->SizeInBytes);
    }
    if (SUCCEEDED(hr))
        hr = device2->CreatePipelineState(
            patched ? (const D3D12_PIPELINE_STATE_STREAM_DESC*)patched : &stream_desc,
            IID_PPV_ARGS(&pso));
    if (patched) devicex_logical_stream_desc_free(patched);
    if (binder) devicex_logical_destroy(binder);
#else
    if (SUCCEEDED(hr))
        hr = device2->CreatePipelineState(&stream_desc, IID_PPV_ARGS(&pso));
#endif
    release(device2);
    bool pso_created = SUCCEEDED(hr);
    if (info_queue) drain_messages(info_queue, log, true);

    bool dispatched = false;
    HRESULT dispatch_hr = E_FAIL;
    if (pso_created && dispatch) {
        ID3D12CommandQueue* queue = nullptr;
        ID3D12CommandAllocator* allocator = nullptr;
        ID3D12GraphicsCommandList* list = nullptr;
        ID3D12GraphicsCommandList6* list6 = nullptr;
        ID3D12Fence* fence = nullptr;
        HANDLE event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
        D3D12_COMMAND_QUEUE_DESC queue_desc = {};
        queue_desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        if (SUCCEEDED(device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue))) &&
            SUCCEEDED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                     IID_PPV_ARGS(&allocator))) &&
            SUCCEEDED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                allocator, nullptr,
                                                IID_PPV_ARGS(&list))) &&
            SUCCEEDED(list->QueryInterface(IID_PPV_ARGS(&list6))) &&
            SUCCEEDED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE,
                                          IID_PPV_ARGS(&fence)))) {
            list->SetPipelineState(pso);
            list6->DispatchMesh(1, 1, 1);
            if (SUCCEEDED(list->Close())) {
                ID3D12CommandList* lists[] = {list};
                queue->ExecuteCommandLists(1, lists);
                if (SUCCEEDED(queue->Signal(fence, 1)) &&
                    event && SUCCEEDED(fence->SetEventOnCompletion(1, event))) {
                    WaitForSingleObject(event, 30000);
                    dispatch_hr = S_OK;
                    dispatched = true;
                }
            }
        }
        if (event) CloseHandle(event);
        release(list6); release(list); release(allocator);
        release(fence); release(queue);
        if (info_queue) drain_messages(info_queue, log, true);
    }

    std::printf("adapter: %s\n", adapter_name.c_str());
    std::printf("debug-layer: %s\n", debug_enabled ? "active" : "off");
    std::printf("mesh-tier: %s\n", mesh_tier ? "supported" : "not supported");
    std::printf("mesh-output-signature: %zu bytes (%s)\n", sig.size(),
                sig_path ? sig_path : "OSG1 part of the MS container");
    std::printf("pso: %s %s\n", pso_created ? "created" : "failed",
                pso_created ? "" : hex((uint32_t)hr).c_str());
    std::printf("dispatch: %s\n", dispatched ? "ok" : (dispatch ? "failed" : "skipped"));
    std::printf("debug-errors: %u warnings: %u\n", log.errors, log.warnings);
    for (const std::string& text : log.first_errors)
        std::printf("  error: %s\n", text.c_str());
    for (const std::string& text : log.first_warnings)
        std::printf("  warning: %s\n", text.c_str());

    if (json_path) {
        FILE* file = std::fopen(json_path, "wb");
        if (file) {
            std::fprintf(file, "{\n");
            std::fprintf(file, " \"schema\": \"vice.mesh-pso/1\",\n");
            std::fprintf(file, " \"adapter\": \"%s\",\n", json_escape(adapter_name).c_str());
            std::fprintf(file, " \"warp\": %s,\n", warp ? "true" : "false");
            std::fprintf(file, " \"debug_layer\": %s,\n", debug_enabled ? "true" : "false");
            std::fprintf(file, " \"mesh_tier\": %s,\n", mesh_tier ? "true" : "false");
            std::fprintf(file, " \"ms_bytes\": %zu,\n", ms.size());
            std::fprintf(file, " \"ps_bytes\": %zu,\n", ps.size());
            std::fprintf(file, " \"mesh_output_signature_bytes\": %zu,\n", sig.size());
            std::fprintf(file, " \"logical_tables\": %s,\n", logical_tables ? "true" : "false");
            std::fprintf(file, " \"pso_created\": %s,\n", pso_created ? "true" : "false");
            std::fprintf(file, " \"pso_hr\": \"%s\",\n", hex((uint32_t)hr).c_str());
            std::fprintf(file, " \"dispatched\": %s,\n", dispatched ? "true" : "false");
            std::fprintf(file, " \"dispatch_hr\": \"%s\",\n", hex((uint32_t)dispatch_hr).c_str());
            std::fprintf(file, " \"debug_errors\": %u,\n", log.errors);
            std::fprintf(file, " \"debug_warnings\": %u,\n", log.warnings);
            std::fprintf(file, " \"debug_info\": %u,\n", log.info);
            std::fprintf(file, " \"first_errors\": [");
            for (size_t i = 0; i < log.first_errors.size(); i++)
                std::fprintf(file, "%s\"%s\"", i ? ", " : "",
                             json_escape(log.first_errors[i]).c_str());
            std::fprintf(file, "],\n \"first_warnings\": [");
            for (size_t i = 0; i < log.first_warnings.size(); i++)
                std::fprintf(file, "%s\"%s\"", i ? ", " : "",
                             json_escape(log.first_warnings[i]).c_str());
            std::fprintf(file, "]\n}\n");
            std::fclose(file);
        }
    }

    release(pso);
    release(root);
    release(info_queue);
    release(device);
    release(adapter);
    release(factory);
    if (!pso_created) return 12;
    if (log.errors) return 15;
    return 0;
}
