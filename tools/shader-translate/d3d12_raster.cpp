// Headless D3D12 raster runner for the translated VS/PS pairs.
//   d3d12_raster <vs.cso> <ps.cso> <W> <H> <out.bin>
//                --vs-proof FILE --ps-proof FILE [--cbv REG SPACE]
//                [--vs-cbv REG SPACE] [--color RRGGBBAA] [--cbv-color RRGGBBAA]
//                [--no-input | --input-layout SPEC] [--warp] [--no-logical-tables]
// Renders one triangle into R32G32B32A32_FLOAT and writes raw rows.
// The target is cleared to --color before the draw, so a degenerate vertex
// export (zero coverage) still produces a deterministic, comparable image.
// --cbv-color seeds the bound constant buffer separately from the clear, so a
// covered texel and a cleared texel can be told apart in the readback.
//
// Root signature: by default the runner declares the logical-HLSL descriptor
// tables (unbounded SRV+UAV per register space 0..18, plus a sampler table) so
// a `--logical-hlsl` VS/PS that binds unbounded resource arrays and the space-7
// buffers %desc_map t2 / %va_map t9 / %va_heap u10 / %user_data u11 creates a
// PSO.  The --cbv / --vs-cbv tables come first, so their root-parameter slots do
// not shift.  --no-logical-tables restores the old CBV-only signature.
//
// Input ABI (matches raster.py's ISG1 resolution):
//   default              POSITION R32G32B32_FLOAT in slot 0 at offset 0.
//   --no-input           empty input layout, no vertex buffer: the shader only
//                        reads SV_VertexID, which DrawInstanced supplies.
//   --input-layout SPEC  SPEC is `SEMANTIC:FORMAT:OFFSET` entries separated by
//                        ';' (e.g. "TEXCOORD0:R32G32B32_FLOAT:0;TEXCOORD1:R32G32_FLOAT:12").
//                        One vertex buffer in slot 0 is filled with the same
//                        synthetic stream raster.py's reference preloads.
// Both proofs must be strict-v1; a placeholder is refused (exit 14).
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

#define CHECK(expr, code, what) do { HRESULT hr_ = (expr); if (FAILED(hr_)) { \
    std::fprintf(stderr, "FAIL %s HRESULT=0x%08lx\n", what, (unsigned long)hr_); return code; } } while (0)

template <class T> struct Ptr { T* p = nullptr; ~Ptr() { if (p) p->Release(); }
    T* operator->() { return p; } T** pp() { return &p; } void** vpp() { return (void**)&p; } };

static std::vector<char> read_file(const char* path) {
    std::vector<char> v; FILE* f = std::fopen(path, "rb"); if (!f) return v;
    std::fseek(f, 0, SEEK_END); long n = std::ftell(f); std::fseek(f, 0, SEEK_SET);
    v.resize(n > 0 ? n : 0); if (n > 0 && std::fread(v.data(), 1, n, f) != (size_t)n) v.clear();
    std::fclose(f); return v;
}

static int check_proof(const char* path) {
    std::vector<char> p = read_file(path);
    if (p.empty()) { std::fprintf(stderr, "REFUSED: cannot read proof %s\n", path); return 14; }
    std::string t(p.begin(), p.end());
    if (t.find("\"gate\": \"strict-v1\"") == std::string::npos ||
        t.find("\"mode\": \"strict\"") == std::string::npos ||
        t.find("LENIENT") != std::string::npos) {
        std::fprintf(stderr, "REFUSED: %s is not a strict-v1 proof\n", path);
        return 14;
    }
    return 0;
}

// The synthetic vertex stream, shared with raster.py's VERTEX_STREAM: vertex i,
// component k.  A FLOAT element reads these words; a UINT/SINT element reads
// the vertex index (0, 1, 2).
static const float kStream[3][4] = {
    {-1.0f, -1.0f, 0.0f, 1.0f},
    { 3.0f, -1.0f, 0.0f, 1.0f},
    {-1.0f,  3.0f, 0.0f, 1.0f},
};

struct InputElement {
    std::string semantic;
    UINT index = 0;
    DXGI_FORMAT format = DXGI_FORMAT_R32G32B32_FLOAT;
    UINT offset = 0;
    UINT components = 3;
    bool is_float = true;
};

static bool parse_format(const std::string& name, DXGI_FORMAT& fmt, UINT& comps, bool& is_float) {
    struct Row { const char* name; DXGI_FORMAT fmt; UINT comps; bool flt; };
    static const Row rows[] = {
        {"R32_FLOAT", DXGI_FORMAT_R32_FLOAT, 1, true},
        {"R32G32_FLOAT", DXGI_FORMAT_R32G32_FLOAT, 2, true},
        {"R32G32B32_FLOAT", DXGI_FORMAT_R32G32B32_FLOAT, 3, true},
        {"R32G32B32A32_FLOAT", DXGI_FORMAT_R32G32B32A32_FLOAT, 4, true},
        {"R32_UINT", DXGI_FORMAT_R32_UINT, 1, false},
        {"R32G32_UINT", DXGI_FORMAT_R32G32_UINT, 2, false},
        {"R32G32B32_UINT", DXGI_FORMAT_R32G32B32_UINT, 3, false},
        {"R32G32B32A32_UINT", DXGI_FORMAT_R32G32B32A32_UINT, 4, false},
        {"R32_SINT", DXGI_FORMAT_R32_SINT, 1, false},
        {"R32G32_SINT", DXGI_FORMAT_R32G32_SINT, 2, false},
        {"R32G32B32_SINT", DXGI_FORMAT_R32G32B32_SINT, 3, false},
        {"R32G32B32A32_SINT", DXGI_FORMAT_R32G32B32A32_SINT, 4, false},
    };
    for (const Row& r : rows) {
        if (name == r.name) { fmt = r.fmt; comps = r.comps; is_float = r.flt; return true; }
    }
    return false;
}

// "TEXCOORD0:R32G32_FLOAT:8;TEXCOORD1:R32_FLOAT:16" -> elements.
static bool parse_layout(const std::string& spec, std::vector<InputElement>& out) {
    size_t at = 0;
    while (at <= spec.size()) {
        size_t end = spec.find(';', at);
        std::string item = spec.substr(at, end == std::string::npos ? std::string::npos : end - at);
        at = (end == std::string::npos) ? spec.size() + 1 : end + 1;
        if (item.empty()) continue;
        size_t c1 = item.find(':');
        size_t c2 = c1 == std::string::npos ? std::string::npos : item.find(':', c1 + 1);
        if (c1 == std::string::npos || c2 == std::string::npos) return false;
        InputElement el;
        std::string sem = item.substr(0, c1);
        size_t digit = sem.find_first_of("0123456789");
        if (digit != std::string::npos) {
            el.semantic = sem.substr(0, digit);
            el.index = (UINT)std::atoi(sem.c_str() + digit);
        } else {
            el.semantic = sem;
        }
        if (!parse_format(item.substr(c1 + 1, c2 - c1 - 1), el.format, el.components, el.is_float))
            return false;
        el.offset = (UINT)std::atoi(item.c_str() + c2 + 1);
        out.push_back(el);
    }
    return !out.empty();
}

static void dump_debug(ID3D12Device* dev) {
    Ptr<ID3D12InfoQueue> iq;
    if (FAILED(dev->QueryInterface(__uuidof(ID3D12InfoQueue), iq.vpp()))) return;
    UINT64 n = iq->GetNumStoredMessages();
    for (UINT64 i = 0; i < n; ++i) {
        SIZE_T len = 0;
        if (FAILED(iq->GetMessage(i, nullptr, &len))) continue;
        std::vector<char> buf(len);
        auto* msg = (D3D12_MESSAGE*)buf.data();
        if (FAILED(iq->GetMessage(i, msg, &len))) continue;
        std::fprintf(stderr, "D3D12: %s\n", msg->pDescription);
    }
}

// Logical-HLSL descriptor tables (see the file header).  One SRV, one UAV and one
// CBV range per register space 0..18 cover registers 0..31 of each class -
// including space 7's t2 (desc_map) / t9 (va_map) / u10 (va_heap) / u11
// (user_data) and the SPIRV_Cross_NumWorkgroups cbuffer SPIRV-Cross emits for
// gl_NumWorkGroups (b0, space 0).  The ranges are bounded because D3D12 refuses to
// append a range after an unbounded one.  Samplers live in the SAMPLER heap, so
// they get their own table (space 0, s0.. unbounded).  57 ranges (58 DWORDs) +
// sampler table (2) = 60 DWORDs, inside D3D12's 64-DWORD root-signature budget.
static const UINT kLogicalSpaces = 19;       // register spaces 0..18
static const UINT kLogicalRegisters = 32;    // registers covered per class/space
static const UINT kUnbounded = 0xFFFFFFFFu;  // D3D12 unbounded descriptor range

struct LogicalTables {
    std::vector<D3D12_DESCRIPTOR_RANGE> resources;
    std::vector<D3D12_DESCRIPTOR_RANGE> samplers;
    D3D12_ROOT_PARAMETER resource_param = {};
    D3D12_ROOT_PARAMETER sampler_param = {};

    // include_cbv is false when the caller supplies explicit --cbv/--vs-cbv
    // tables: a register must map to exactly one root parameter, so a logical CBV
    // range covering b0..b31 would collide with an explicit CBV at, say, b21.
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
    if (argc < 6) {
        std::fprintf(stderr, "usage: d3d12_raster vs.cso ps.cso W H out.bin --vs-proof F --ps-proof F [--cbv R S] [--vs-cbv R S] [--color RRGGBBAA] [--cbv-color RRGGBBAA] [--no-input | --input-layout SPEC] [--warp] [--no-logical-tables] [--pso-only]\n");
        return 2;
    }
    const char* vsp = argv[1]; const char* psp = argv[2];
    UINT W = atoi(argv[3]), H = atoi(argv[4]); const char* out = argv[5];
    std::string vsProof, psProof;
    bool warp = false, hasCbv = false, hasVsCbv = false;
    bool noInput = false;
    bool logicalTables = true;
    bool psoOnly = false;
    std::vector<InputElement> layout;
    UINT cbvReg = 0, cbvSpace = 0, vsCbvReg = 0, vsCbvSpace = 0;
    float col[4] = {0.2f, 0.4f, 0.6f, 1.0f};
    float cbvCol[4] = {0.2f, 0.4f, 0.6f, 1.0f};
    bool hasCbvCol = false;
    for (int i = 6; i < argc; ++i) {
        if (!std::strcmp(argv[i], "--vs-proof") && i + 1 < argc) vsProof = argv[++i];
        else if (!std::strcmp(argv[i], "--ps-proof") && i + 1 < argc) psProof = argv[++i];
        else if (!std::strcmp(argv[i], "--cbv") && i + 2 < argc) {
            cbvReg = atoi(argv[++i]); cbvSpace = atoi(argv[++i]); hasCbv = true;
        } else if (!std::strcmp(argv[i], "--vs-cbv") && i + 2 < argc) {
            vsCbvReg = atoi(argv[++i]); vsCbvSpace = atoi(argv[++i]); hasVsCbv = true;
        } else if (!std::strcmp(argv[i], "--color") && i + 1 < argc) {
            unsigned r = 0, g = 0, b = 0, a = 0;
            if (std::sscanf(argv[++i], "%2x%2x%2x%2x", &r, &g, &b, &a) == 4) {
                col[0] = r / 255.0f; col[1] = g / 255.0f; col[2] = b / 255.0f; col[3] = a / 255.0f;
            }
        } else if (!std::strcmp(argv[i], "--cbv-color") && i + 1 < argc) {
            unsigned r = 0, g = 0, b = 0, a = 0;
            if (std::sscanf(argv[++i], "%2x%2x%2x%2x", &r, &g, &b, &a) == 4) {
                cbvCol[0] = r / 255.0f; cbvCol[1] = g / 255.0f;
                cbvCol[2] = b / 255.0f; cbvCol[3] = a / 255.0f; hasCbvCol = true;
            }
        } else if (!std::strcmp(argv[i], "--no-input")) noInput = true;
        else if (!std::strcmp(argv[i], "--input-layout") && i + 1 < argc) {
            if (!parse_layout(argv[++i], layout)) {
                std::fprintf(stderr, "bad --input-layout spec\n"); return 2;
            }
        } else if (!std::strcmp(argv[i], "--warp")) warp = true;
        else if (!std::strcmp(argv[i], "--no-logical-tables")) logicalTables = false;
        else if (!std::strcmp(argv[i], "--pso-only")) psoOnly = true;
        else { std::fprintf(stderr, "unknown argument %s\n", argv[i]); return 2; }
    }
    if (noInput && !layout.empty()) {
        std::fprintf(stderr, "--no-input and --input-layout are exclusive\n"); return 2;
    }
    if (!hasCbvCol) std::memcpy(cbvCol, col, sizeof(cbvCol));
    // --pso-only is a PSO-creation check, not a draw: it does not need the
    // strict-v1 translation proofs that gate a real render, and it stops after
    // CreateGraphicsPipelineState.
    if (psoOnly) {
        std::printf("proofs: skipped (--pso-only)\n");
    } else {
        int pr = check_proof(vsProof.c_str()); if (pr) return pr;
        pr = check_proof(psProof.c_str()); if (pr) return pr;
        std::printf("proofs: strict-v1 ok (vs+ps)\n");
    }
    std::vector<char> vs = read_file(vsp), ps = read_file(psp);
    if (vs.empty() || ps.empty()) { std::fprintf(stderr, "FAIL cannot read shaders\n"); return 2; }

    Ptr<IDXGIFactory4> factory;
    { Ptr<ID3D12Debug> dbg; if (SUCCEEDED(D3D12GetDebugInterface(__uuidof(ID3D12Debug), dbg.vpp()))) dbg->EnableDebugLayer(); }
    CHECK(CreateDXGIFactory1(__uuidof(IDXGIFactory4), factory.vpp()), 10, "CreateDXGIFactory1");
    Ptr<IDXGIAdapter1> adapter;
    if (warp) CHECK(factory->EnumWarpAdapter(__uuidof(IDXGIAdapter1), adapter.vpp()), 10, "EnumWarpAdapter");
    else CHECK(factory->EnumAdapters1(0, adapter.pp()), 10, "EnumAdapters1");
    DXGI_ADAPTER_DESC1 ad{}; adapter->GetDesc1(&ad);
    std::printf("adapter: %ls\n", ad.Description);
    Ptr<ID3D12Device> dev;
    CHECK(D3D12CreateDevice(adapter.p, D3D_FEATURE_LEVEL_11_0, __uuidof(ID3D12Device), dev.vpp()), 10, "D3D12CreateDevice");

    // Root signature.  The --cbv / --vs-cbv tables come first (so their slots do
    // not shift), then the logical-HLSL SRV/UAV and sampler tables.
    std::vector<D3D12_DESCRIPTOR_RANGE> cbv_ranges;
    cbv_ranges.reserve(2);
    std::vector<D3D12_ROOT_PARAMETER> params;
    params.reserve(4);
    int psSlot = -1, vsSlot = -1;
    if (hasCbv) {
        cbv_ranges.push_back({D3D12_DESCRIPTOR_RANGE_TYPE_CBV, 1, cbvReg, cbvSpace, 0});
        D3D12_ROOT_PARAMETER p{};
        p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        p.DescriptorTable = {1, &cbv_ranges.back()};
        p.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
        psSlot = (int)params.size();
        params.push_back(p);
    }
    if (hasVsCbv) {
        cbv_ranges.push_back({D3D12_DESCRIPTOR_RANGE_TYPE_CBV, 1, vsCbvReg, vsCbvSpace, 0});
        D3D12_ROOT_PARAMETER p{};
        p.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        p.DescriptorTable = {1, &cbv_ranges.back()};
        p.ShaderVisibility = D3D12_SHADER_VISIBILITY_VERTEX;
        vsSlot = (int)params.size();
        params.push_back(p);
    }
    LogicalTables tables;
    if (logicalTables) {
        tables.build(cbv_ranges.empty());   // no CBV ranges when explicit CBVs exist
        params.push_back(tables.resource_param);
        params.push_back(tables.sampler_param);
    }
    const UINT nparams = (UINT)cbv_ranges.size();       // CBV tables (for the heap)
    D3D12_ROOT_SIGNATURE_DESC rsd{(UINT)params.size(), params.empty() ? nullptr : params.data(),
                                  0, nullptr,
                                  D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT};
    Ptr<ID3DBlob> rsblob, rserr;
    CHECK(D3D12SerializeRootSignature(&rsd, D3D_ROOT_SIGNATURE_VERSION_1, rsblob.pp(), rserr.pp()), 11, "SerializeRootSignature");
    Ptr<ID3D12RootSignature> rs;
    CHECK(dev->CreateRootSignature(0, rsblob->GetBufferPointer(), rsblob->GetBufferSize(), __uuidof(ID3D12RootSignature), rs.vpp()), 11, "CreateRootSignature");

    std::vector<D3D12_INPUT_ELEMENT_DESC> il;
    if (!noInput && layout.empty()) {
        InputElement el;
        el.semantic = "POSITION"; el.index = 0;
        el.format = DXGI_FORMAT_R32G32B32_FLOAT; el.offset = 0;
        el.components = 3; el.is_float = true;
        layout.push_back(el);
    }
    for (const InputElement& el : layout) {
        D3D12_INPUT_ELEMENT_DESC d{};
        d.SemanticName = el.semantic.c_str();   // layout outlives the PSO
        d.SemanticIndex = el.index;
        d.Format = el.format;
        d.InputSlot = 0;
        d.AlignedByteOffset = el.offset;
        d.InputSlotClass = D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA;
        d.InstanceDataStepRate = 0;
        il.push_back(d);
    }
    UINT stride = 0;
    for (const InputElement& el : layout) {
        UINT end = el.offset + 4 * el.components;
        if (end > stride) stride = end;
    }
    stride = (stride + 3) & ~3u;
    D3D12_GRAPHICS_PIPELINE_STATE_DESC pd{};
    pd.pRootSignature = rs.p;
    pd.VS = {vs.data(), vs.size()};
    pd.PS = {ps.data(), ps.size()};
    pd.InputLayout = {il.empty() ? nullptr : il.data(), (UINT)il.size()};
    pd.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    pd.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT;
    pd.NumRenderTargets = 1;
    pd.SampleDesc.Count = 1;
    pd.SampleMask = 0xFFFFFFFF;
    pd.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
    pd.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    pd.RasterizerState.DepthClipEnable = TRUE;
    pd.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
    pd.DepthStencilState.DepthEnable = FALSE;
    pd.DepthStencilState.StencilEnable = FALSE;
    Ptr<ID3D12PipelineState> pso;
    {
        HRESULT hr = dev->CreateGraphicsPipelineState(&pd, __uuidof(ID3D12PipelineState), pso.vpp());
        if (FAILED(hr)) {
            std::fprintf(stderr, "FAIL CreateGraphicsPipelineState HRESULT=0x%08lx\n", (unsigned long)hr);
            dump_debug(dev.p);
            return 12;
        }
    }
    if (psoOnly) {
        std::printf("pso: created (--pso-only, no draw)\n");
        std::printf("logical-tables: %s\n", logicalTables ? "on" : "off");
        return 0;
    }

    const DXGI_FORMAT fmt = DXGI_FORMAT_R32G32B32A32_FLOAT; const UINT texel = 16;
    D3D12_HEAP_PROPERTIES hdef{D3D12_HEAP_TYPE_DEFAULT}, hup{D3D12_HEAP_TYPE_UPLOAD}, hrb{D3D12_HEAP_TYPE_READBACK};
    D3D12_RESOURCE_DESC td{};
    td.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D; td.Width = W; td.Height = H;
    td.DepthOrArraySize = 1; td.MipLevels = 1; td.Format = fmt; td.SampleDesc.Count = 1;
    td.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
    D3D12_CLEAR_VALUE clear{}; clear.Format = fmt;
    Ptr<ID3D12Resource> target, tup, rb, vbuf, vup, cbuf;
    CHECK(dev->CreateCommittedResource(&hdef, D3D12_HEAP_FLAG_NONE, &td, D3D12_RESOURCE_STATE_RENDER_TARGET, &clear,
          __uuidof(ID3D12Resource), target.vpp()), 13, "Create target");
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp{}; UINT64 total = 0;
    dev->GetCopyableFootprints(&td, 0, 1, 0, &fp, nullptr, nullptr, &total);
    D3D12_RESOURCE_DESC bd{}; bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER; bd.Width = total;
    bd.Height = 1; bd.DepthOrArraySize = 1; bd.MipLevels = 1; bd.SampleDesc.Count = 1;
    bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    CHECK(dev->CreateCommittedResource(&hrb, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
          __uuidof(ID3D12Resource), rb.vpp()), 13, "Create readback");
    {
        D3D12_RESOURCE_DESC vd{}; vd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        vd.Width = (UINT64)(stride ? stride : 4) * 3;
        vd.Height = 1; vd.DepthOrArraySize = 1; vd.MipLevels = 1; vd.SampleDesc.Count = 1;
        vd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        CHECK(dev->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &vd, D3D12_RESOURCE_STATE_GENERIC_READ, nullptr,
              __uuidof(ID3D12Resource), vup.vpp()), 13, "Create vertex upload");
        uint8_t* m = nullptr; CHECK(vup->Map(0, nullptr, (void**)&m), 13, "Map vertex upload");
        std::memset(m, 0, (size_t)(stride ? stride : 4) * 3);
        for (UINT v = 0; v < 3; ++v) {
            for (const InputElement& el : layout) {
                for (UINT c = 0; c < el.components; ++c) {
                    uint32_t bits;
                    if (el.is_float) {
                        float f = kStream[v][c];
                        std::memcpy(&bits, &f, 4);
                    } else {
                        bits = v;               // UINT/SINT elements get the vertex index
                    }
                    std::memcpy(m + (size_t)v * stride + el.offset + 4 * c, &bits, 4);
                }
            }
        }
        vup->Unmap(0, nullptr);
    }
    const bool anyCbv = hasCbv || hasVsCbv;
    if (anyCbv) {
        D3D12_RESOURCE_DESC cbd{}; cbd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER; cbd.Width = 4096;
        cbd.Height = 1; cbd.DepthOrArraySize = 1; cbd.MipLevels = 1; cbd.SampleDesc.Count = 1;
        cbd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        CHECK(dev->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &cbd, D3D12_RESOURCE_STATE_GENERIC_READ, nullptr,
              __uuidof(ID3D12Resource), cbuf.vpp()), 13, "Create CBV buffer");
        uint8_t* m = nullptr; CHECK(cbuf->Map(0, nullptr, (void**)&m), 13, "Map CBV");
        uint32_t c0[4];
        std::memcpy(c0, cbvCol, 16);
        std::memcpy(m, c0, 16);
        for (UINT i = 4; i < 1024; ++i) { uint32_t v = i + 1; std::memcpy(m + 4 * i, &v, 4); }
        cbuf->Unmap(0, nullptr);
    }
    Ptr<ID3D12DescriptorHeap> heap;
    D3D12_GPU_DESCRIPTOR_HANDLE psTable{}, vsTable{};
    if (anyCbv) {
        D3D12_DESCRIPTOR_HEAP_DESC hd{D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, nparams,
                                      D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        CHECK(dev->CreateDescriptorHeap(&hd, __uuidof(ID3D12DescriptorHeap), heap.vpp()), 13, "CreateDescriptorHeap");
        UINT inc = dev->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        D3D12_CPU_DESCRIPTOR_HANDLE cpu = heap->GetCPUDescriptorHandleForHeapStart();
        D3D12_GPU_DESCRIPTOR_HANDLE gpu = heap->GetGPUDescriptorHandleForHeapStart();
        D3D12_CONSTANT_BUFFER_VIEW_DESC cbv{};
        cbv.BufferLocation = cbuf->GetGPUVirtualAddress(); cbv.SizeInBytes = 4096;
        UINT slot = 0;
        if (hasCbv) {
            dev->CreateConstantBufferView(&cbv, cpu);
            psTable = gpu; slot++;
            cpu.ptr += inc; gpu.ptr += inc;
        }
        if (hasVsCbv) {
            dev->CreateConstantBufferView(&cbv, cpu);
            vsTable = gpu; slot++;
        }
        (void)slot;
    }
    D3D12_RENDER_TARGET_VIEW_DESC rtvd{}; rtvd.Format = fmt; rtvd.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2D;
    Ptr<ID3D12DescriptorHeap> rtvHeap;
    D3D12_DESCRIPTOR_HEAP_DESC rhd{D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
    CHECK(dev->CreateDescriptorHeap(&rhd, __uuidof(ID3D12DescriptorHeap), rtvHeap.vpp()), 13, "Create RTV heap");
    D3D12_CPU_DESCRIPTOR_HANDLE rtv = rtvHeap->GetCPUDescriptorHandleForHeapStart();
    dev->CreateRenderTargetView(target.p, &rtvd, rtv);

    Ptr<ID3D12CommandAllocator> alloc; Ptr<ID3D12GraphicsCommandList> cl; Ptr<ID3D12CommandQueue> q; Ptr<ID3D12Fence> fence;
    D3D12_COMMAND_QUEUE_DESC qd{D3D12_COMMAND_LIST_TYPE_DIRECT};
    CHECK(dev->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue), q.vpp()), 13, "CreateCommandQueue");
    CHECK(dev->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, __uuidof(ID3D12CommandAllocator), alloc.vpp()), 13, "CreateCommandAllocator");
    CHECK(dev->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc.p, pso.p, __uuidof(ID3D12GraphicsCommandList), cl.vpp()), 13, "CreateCommandList");
    CHECK(dev->CreateFence(0, D3D12_FENCE_FLAG_NONE, __uuidof(ID3D12Fence), fence.vpp()), 13, "CreateFence");

    D3D12_RESOURCE_BARRIER b{}; b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    D3D12_VIEWPORT vp{0, 0, (float)W, (float)H, 0, 1}; cl->RSSetViewports(1, &vp);
    D3D12_RECT sc{0, 0, (LONG)W, (LONG)H}; cl->RSSetScissorRects(1, &sc);
    cl->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
    // Deterministic background for a degenerate/zero-coverage VS.  The
    // reference runner receives the same --color value.
    cl->ClearRenderTargetView(rtv, col, 0, nullptr);
    if (anyCbv) {
        ID3D12DescriptorHeap* heaps[] = {heap.p}; cl->SetDescriptorHeaps(1, heaps);
        cl->SetGraphicsRootSignature(rs.p);
        if (psSlot >= 0) cl->SetGraphicsRootDescriptorTable((UINT)psSlot, psTable);
        if (vsSlot >= 0) cl->SetGraphicsRootDescriptorTable((UINT)vsSlot, vsTable);
    } else {
        cl->SetGraphicsRootSignature(rs.p);
    }
    if (!il.empty()) {
        D3D12_VERTEX_BUFFER_VIEW vbv{vup->GetGPUVirtualAddress(), stride * 3, stride};
        cl->IASetVertexBuffers(0, 1, &vbv);
    }
    cl->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    cl->DrawInstanced(3, 1, 0, 0);
    D3D12_RESOURCE_BARRIER tb{}; tb.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    tb.Transition.pResource = target.p; tb.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    tb.Transition.StateBefore = D3D12_RESOURCE_STATE_RENDER_TARGET; tb.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
    cl->ResourceBarrier(1, &tb);
    D3D12_TEXTURE_COPY_LOCATION dst{rb.p, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT}; dst.PlacedFootprint = fp;
    D3D12_TEXTURE_COPY_LOCATION src{target.p, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}; src.SubresourceIndex = 0;
    cl->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
    HRESULT hrClose = cl->Close();
    if (FAILED(hrClose)) { std::fprintf(stderr, "FAIL Close HRESULT=0x%08lx\n", (unsigned long)hrClose); dump_debug(dev.p); return 13; }
    ID3D12CommandList* lists[] = {cl.p}; q->ExecuteCommandLists(1, lists);
    CHECK(q->Signal(fence.p, 1), 13, "Signal");
    HANDLE ev = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    fence->SetEventOnCompletion(1, ev);
    if (WaitForSingleObject(ev, 10000) != WAIT_OBJECT_0) { std::fprintf(stderr, "FAIL GPU timeout\n"); return 13; }
    CloseHandle(ev);
    CHECK(dev->GetDeviceRemovedReason(), 13, "device removed");
    uint8_t* m = nullptr; D3D12_RANGE rr{0, (SIZE_T)total};
    CHECK(rb->Map(0, &rr, (void**)&m), 13, "Map readback");
    FILE* f = std::fopen(out, "wb");
    if (!f) { std::fprintf(stderr, "FAIL cannot write %s\n", out); return 13; }
    for (UINT y = 0; y < H; ++y) std::fwrite(m + y * fp.Footprint.RowPitch, texel, W, f);
    std::fclose(f); D3D12_RANGE none{0, 0}; rb->Unmap(0, &none);
    std::printf("ok: raster %ux%u -> %s\n", W, H, out);
    return 0;
}
