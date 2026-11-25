// d3d12_microtest.cpp -- one-draw GPU micro-test for the logical-HLSL contract.
//
// A fullscreen triangle is drawn into a 1x1 R32G32B32A32_FLOAT target, so the
// readback is exactly 16 bytes (four float32 values).  The vertex stage exports
// POSITION plus a per-vertex TEXCOORD0 colour; the pixel stage is supplied by
// the caller (DXIL compiled by dxc) and can read the flat colour, sample a
// texture, or use a comparison sampler.
//
//   d3d12_microtest --vs vs.dxil --ps ps.dxil --out out.bin
//                   [--texture FORMAT W H datafile] [--compare] [--warp]
//
// --texture creates a 2D texture in the given DXGI format; the data file is
// tightly packed (row pitch = file bytes / rows).  --compare installs a
// D3D12_FILTER_COMPARISON_MIN_MAG_MIP_POINT sampler with LESS_EQUAL for
// SampleCmpLevelZero.  Otherwise a point sampler with CLAMP addressing is used.
// SRVs cover t0..t31 of space 0; the sampler table covers s0..s7 of space 0.
//
// Exit codes: 0 ok, 2 usage/io, 3 device, 4 root signature, 5 PSO,
//             6 texture, 7 draw/readback.
//
// Clean-room; no Microsoft or AMD code.

#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <vector>

#define CHECK(expr, code, what) do { HRESULT hr_ = (expr); if (FAILED(hr_)) { \
    std::fprintf(stderr, "FAIL %s HRESULT=0x%08lx\n", what, (unsigned long)hr_); return code; } } while (0)

namespace {

struct Ptr {
    IUnknown* p = nullptr;
    ~Ptr() { if (p) p->Release(); }
    template <class T> T* as() { return (T*)p; }
    template <class T> T** pp() { return (T**)&p; }
    void** vpp() { return (void**)&p; }
};

std::vector<char> read_file(const char* path) {
    std::vector<char> v;
    FILE* f = std::fopen(path, "rb");
    if (!f) return v;
    std::fseek(f, 0, SEEK_END);
    long n = std::ftell(f);
    std::fseek(f, 0, SEEK_SET);
    if (n > 0) v.resize((size_t)n);
    if (n > 0 && std::fread(v.data(), 1, (size_t)n, f) != (size_t)n) v.clear();
    std::fclose(f);
    return v;
}

bool write_file(const char* path, const void* data, size_t size) {
    FILE* f = std::fopen(path, "wb");
    if (!f) return false;
    size_t put = size ? std::fwrite(data, 1, size, f) : 0;
    std::fclose(f);
    return put == size;
}

void dump_debug(ID3D12Device* dev) {
    Ptr q;
    if (FAILED(dev->QueryInterface(__uuidof(ID3D12InfoQueue), q.vpp()))) return;
    ID3D12InfoQueue* iq = q.as<ID3D12InfoQueue>();
    UINT64 n = iq->GetNumStoredMessages();
    for (UINT64 i = 0; i < n; ++i) {
        SIZE_T len = 0;
        if (FAILED(iq->GetMessage(i, nullptr, &len))) continue;
        std::vector<char> buf(len);
        D3D12_MESSAGE* msg = (D3D12_MESSAGE*)buf.data();
        if (FAILED(iq->GetMessage(i, msg, &len))) continue;
        std::fprintf(stderr, "D3D12: %s\n", msg->pDescription);
    }
}

struct Args {
    std::string vs, ps, out, texture;
    UINT tex_format = 0, tex_w = 0, tex_h = 0;
    bool has_texture = false, compare = false, warp = false;
};

// The synthetic fullscreen triangle.  The three colours are deliberately
// distinct and non-interpolating-friendly so a lost "flat" qualifier changes
// the centre pixel.
const float kPos[3][2] = {{-1.0f, -1.0f}, {3.0f, -1.0f}, {-1.0f, 3.0f}};
const float kCol[3][4] = {
    {0.25f, 0.5f, 0.75f, 1.0f},
    {10.0f, 20.0f, 30.0f, 40.0f},
    {-5.0f, -6.0f, -7.0f, -8.0f},
};

} // namespace

int main(int argc, char** argv) {
    Args args;
    for (int i = 1; i < argc; ++i) {
        const char* a = argv[i];
        auto next = [&](const char* what) -> const char* {
            if (i + 1 >= argc) { std::fprintf(stderr, "%s needs a value\n", what); std::exit(2); }
            return argv[++i];
        };
        if (!std::strcmp(a, "--vs")) args.vs = next(a);
        else if (!std::strcmp(a, "--ps")) args.ps = next(a);
        else if (!std::strcmp(a, "--out")) args.out = next(a);
        else if (!std::strcmp(a, "--texture")) {
            args.tex_format = (UINT)std::strtoul(next(a), nullptr, 0);
            args.tex_w = (UINT)std::strtoul(next(a), nullptr, 0);
            args.tex_h = (UINT)std::strtoul(next(a), nullptr, 0);
            args.texture = next(a);
            args.has_texture = true;
        } else if (!std::strcmp(a, "--compare")) args.compare = true;
        else if (!std::strcmp(a, "--warp")) args.warp = true;
        else { std::fprintf(stderr, "unknown argument %s\n", a); return 2; }
    }
    if (args.vs.empty() || args.ps.empty() || args.out.empty()) {
        std::fprintf(stderr, "usage: d3d12_microtest --vs f --ps f --out f "
                             "[--texture FORMAT W H datafile] [--compare] [--warp]\n");
        return 2;
    }
    std::vector<char> vs = read_file(args.vs.c_str());
    std::vector<char> ps = read_file(args.ps.c_str());
    if (vs.empty() || ps.empty()) { std::fprintf(stderr, "FAIL cannot read shaders\n"); return 2; }

    Ptr factory;
    {
        Ptr dbg;
        if (SUCCEEDED(D3D12GetDebugInterface(__uuidof(ID3D12Debug), dbg.vpp())))
            dbg.as<ID3D12Debug>()->EnableDebugLayer();
    }
    CHECK(CreateDXGIFactory1(__uuidof(IDXGIFactory4), factory.vpp()), 3, "CreateDXGIFactory1");
    IDXGIFactory4* fac = factory.as<IDXGIFactory4>();
    Ptr adapter;
    if (args.warp) CHECK(fac->EnumWarpAdapter(__uuidof(IDXGIAdapter1), adapter.vpp()), 3, "EnumWarpAdapter");
    else CHECK(fac->EnumAdapters1(0, adapter.pp<IDXGIAdapter1>()), 3, "EnumAdapters1");
    Ptr dev;
    CHECK(D3D12CreateDevice(adapter.as<IDXGIAdapter1>(), D3D_FEATURE_LEVEL_11_0,
                            __uuidof(ID3D12Device), dev.vpp()), 3, "D3D12CreateDevice");
    ID3D12Device* device = dev.as<ID3D12Device>();

    // Root signature: SRV table t0..t31 space0 + sampler table s0..s7 space0 when
    // a texture is present; otherwise an empty signature.
    D3D12_DESCRIPTOR_RANGE ranges[2] = {};
    D3D12_ROOT_PARAMETER params[2] = {};
    UINT nparams = 0;
    if (args.has_texture) {
        ranges[0] = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 32, 0, 0, 0};
        ranges[1] = {D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER, 8, 0, 0, 0};
        params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[0].DescriptorTable = {1, &ranges[0]};
        params[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[1].DescriptorTable = {1, &ranges[1]};
        params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
        nparams = 2;
    }
    D3D12_ROOT_SIGNATURE_DESC rsd{nparams, nparams ? params : nullptr, 0, nullptr,
                                  D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT};
    Ptr rsblob, rserr, rs;
    CHECK(D3D12SerializeRootSignature(&rsd, D3D_ROOT_SIGNATURE_VERSION_1,
                                      rsblob.pp<ID3DBlob>(), rserr.pp<ID3DBlob>()),
          4, "SerializeRootSignature");
    CHECK(device->CreateRootSignature(0, rsblob.as<ID3DBlob>()->GetBufferPointer(),
                                      rsblob.as<ID3DBlob>()->GetBufferSize(),
                                      __uuidof(ID3D12RootSignature), rs.vpp()), 4, "CreateRootSignature");

    D3D12_INPUT_ELEMENT_DESC il[2] = {};
    il[0] = {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0,
             D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0};
    il[1] = {"TEXCOORD", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 8,
             D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC pd = {};
    pd.pRootSignature = rs.as<ID3D12RootSignature>();
    pd.VS = {vs.data(), vs.size()};
    pd.PS = {ps.data(), ps.size()};
    pd.InputLayout = {il, 2};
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
    Ptr pso;
    {
        HRESULT hr = device->CreateGraphicsPipelineState(&pd, __uuidof(ID3D12PipelineState), pso.vpp());
        if (FAILED(hr)) {
            std::fprintf(stderr, "FAIL CreateGraphicsPipelineState HRESULT=0x%08lx\n", (unsigned long)hr);
            dump_debug(device);
            return 5;
        }
    }

    const DXGI_FORMAT rtfmt = DXGI_FORMAT_R32G32B32A32_FLOAT;
    D3D12_HEAP_PROPERTIES hdef = {};
    D3D12_HEAP_PROPERTIES hup = {};
    D3D12_HEAP_PROPERTIES hrb = {};
    hdef.Type = D3D12_HEAP_TYPE_DEFAULT;
    hup.Type = D3D12_HEAP_TYPE_UPLOAD;
    hrb.Type = D3D12_HEAP_TYPE_READBACK;
    D3D12_RESOURCE_DESC td = {};
    td.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    td.Width = 1; td.Height = 1; td.DepthOrArraySize = 1; td.MipLevels = 1;
    td.Format = rtfmt; td.SampleDesc.Count = 1;
    td.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
    D3D12_CLEAR_VALUE clear = {};
    clear.Format = rtfmt;
    Ptr target, rb, vup;
    CHECK(device->CreateCommittedResource(&hdef, D3D12_HEAP_FLAG_NONE, &td,
                                          D3D12_RESOURCE_STATE_RENDER_TARGET, &clear,
                                          __uuidof(ID3D12Resource), target.vpp()), 6, "Create target");
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp = {};
    UINT64 total = 0;
    device->GetCopyableFootprints(&td, 0, 1, 0, &fp, nullptr, nullptr, &total);
    D3D12_RESOURCE_DESC bd = {};
    bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    bd.Width = total; bd.Height = 1; bd.DepthOrArraySize = 1; bd.MipLevels = 1;
    bd.SampleDesc.Count = 1; bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    CHECK(device->CreateCommittedResource(&hrb, D3D12_HEAP_FLAG_NONE, &bd,
                                          D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
                                          __uuidof(ID3D12Resource), rb.vpp()), 7, "Create readback");

    // Vertex buffer: 3 vertices, stride 24 (float2 position + float4 colour).
    const UINT stride = 24;
    {
        D3D12_RESOURCE_DESC vd = {};
        vd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        vd.Width = stride * 3; vd.Height = 1; vd.DepthOrArraySize = 1; vd.MipLevels = 1;
        vd.SampleDesc.Count = 1; vd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        CHECK(device->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &vd,
                                              D3D12_RESOURCE_STATE_GENERIC_READ, nullptr,
                                              __uuidof(ID3D12Resource), vup.vpp()), 6, "Create vertex upload");
        uint8_t* m = nullptr;
        CHECK(vup.as<ID3D12Resource>()->Map(0, nullptr, (void**)&m), 6, "Map vertex upload");
        for (UINT v = 0; v < 3; ++v) {
            std::memcpy(m + v * stride, kPos[v], 8);
            std::memcpy(m + v * stride + 8, kCol[v], 16);
        }
        vup.as<ID3D12Resource>()->Unmap(0, nullptr);
    }

    // Optional source texture + descriptor heaps.
    Ptr tex, tup, srv_heap, samp_heap;
    if (args.has_texture) {
        std::vector<char> data = read_file(args.texture.c_str());
        if (data.empty() || args.tex_w == 0 || args.tex_h == 0) {
            std::fprintf(stderr, "FAIL cannot read texture %s\n", args.texture.c_str());
            return 6;
        }
        D3D12_RESOURCE_DESC texd = {};
        texd.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        texd.Width = args.tex_w; texd.Height = args.tex_h;
        texd.DepthOrArraySize = 1; texd.MipLevels = 1;
        texd.Format = (DXGI_FORMAT)args.tex_format; texd.SampleDesc.Count = 1;
        CHECK(device->CreateCommittedResource(&hdef, D3D12_HEAP_FLAG_NONE, &texd,
                                              D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
                                              __uuidof(ID3D12Resource), tex.vpp()), 6, "Create texture");
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT tfp = {};
        UINT trows = 0;
        UINT64 ttotal = 0;
        device->GetCopyableFootprints(&texd, 0, 1, 0, &tfp, &trows, nullptr, &ttotal);
        bool block = args.tex_format >= 70 && args.tex_format <= 84;
        UINT data_rows = block ? (args.tex_h + 3) / 4 : args.tex_h;
        if (data_rows == 0) data_rows = 1;
        D3D12_RESOURCE_DESC ub = {};
        ub.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        ub.Width = ttotal; ub.Height = 1; ub.DepthOrArraySize = 1; ub.MipLevels = 1;
        ub.SampleDesc.Count = 1; ub.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        CHECK(device->CreateCommittedResource(&hup, D3D12_HEAP_FLAG_NONE, &ub,
                                              D3D12_RESOURCE_STATE_GENERIC_READ, nullptr,
                                              __uuidof(ID3D12Resource), tup.vpp()), 6, "Create texture upload");
        uint8_t* m = nullptr;
        CHECK(tup.as<ID3D12Resource>()->Map(0, nullptr, (void**)&m), 6, "Map texture upload");
        size_t tight = data.size() / data_rows;
        if (tight == 0 || tight > tfp.Footprint.RowPitch) {
            std::fprintf(stderr, "FAIL texture data %zu bytes does not fit %u rows of %u\n",
                         data.size(), data_rows, tfp.Footprint.RowPitch);
            return 6;
        }
        for (UINT row = 0; row < data_rows; ++row)
            std::memcpy(m + row * tfp.Footprint.RowPitch, data.data() + row * tight, tight);
        tup.as<ID3D12Resource>()->Unmap(0, nullptr);

        D3D12_DESCRIPTOR_HEAP_DESC shd = {D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 32,
                                          D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        CHECK(device->CreateDescriptorHeap(&shd, __uuidof(ID3D12DescriptorHeap), srv_heap.vpp()),
              6, "Create SRV heap");
        UINT inc = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        D3D12_CPU_DESCRIPTOR_HANDLE cpu = srv_heap.as<ID3D12DescriptorHeap>()->GetCPUDescriptorHandleForHeapStart();
        D3D12_SHADER_RESOURCE_VIEW_DESC srv = {};
        srv.Format = (DXGI_FORMAT)args.tex_format;
        srv.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
        srv.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
        srv.Texture2D.MipLevels = 1;
        for (UINT r = 0; r < 32; ++r) {
            device->CreateShaderResourceView(tex.as<ID3D12Resource>(), &srv, cpu);
            cpu.ptr += inc;
        }

        D3D12_DESCRIPTOR_HEAP_DESC smd = {D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 8,
                                          D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
        CHECK(device->CreateDescriptorHeap(&smd, __uuidof(ID3D12DescriptorHeap), samp_heap.vpp()),
              6, "Create sampler heap");
        UINT sinc = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER);
        D3D12_CPU_DESCRIPTOR_HANDLE scpu = samp_heap.as<ID3D12DescriptorHeap>()->GetCPUDescriptorHandleForHeapStart();
        D3D12_SAMPLER_DESC sdesc = {};
        sdesc.Filter = args.compare ? D3D12_FILTER_COMPARISON_MIN_MAG_MIP_POINT
                                    : D3D12_FILTER_MIN_MAG_MIP_POINT;
        sdesc.AddressU = sdesc.AddressV = sdesc.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
        sdesc.ComparisonFunc = args.compare ? D3D12_COMPARISON_FUNC_LESS_EQUAL
                                            : D3D12_COMPARISON_FUNC_ALWAYS;
        sdesc.MaxLOD = D3D12_FLOAT32_MAX;
        for (UINT s = 0; s < 8; ++s) {
            device->CreateSampler(&sdesc, scpu);
            scpu.ptr += sinc;
        }
    }

    Ptr alloc, cl, queue, fence;
    D3D12_COMMAND_QUEUE_DESC qd = {};
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    CHECK(device->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue), queue.vpp()), 7, "CreateCommandQueue");
    CHECK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                         __uuidof(ID3D12CommandAllocator), alloc.vpp()), 7, "CreateCommandAllocator");
    CHECK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT,
                                    alloc.as<ID3D12CommandAllocator>(), pso.as<ID3D12PipelineState>(),
                                    __uuidof(ID3D12GraphicsCommandList), cl.vpp()), 7, "CreateCommandList");
    CHECK(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, __uuidof(ID3D12Fence), fence.vpp()), 7, "CreateFence");
    ID3D12GraphicsCommandList* list = cl.as<ID3D12GraphicsCommandList>();

    if (args.has_texture) {
        D3D12_TEXTURE_COPY_LOCATION dst = {};
        dst.pResource = tex.as<ID3D12Resource>();
        dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        dst.SubresourceIndex = 0;
        D3D12_TEXTURE_COPY_LOCATION src = {};
        src.pResource = tup.as<ID3D12Resource>();
        src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        src.PlacedFootprint = {};
        src.PlacedFootprint.Footprint.Format = (DXGI_FORMAT)args.tex_format;
        src.PlacedFootprint.Footprint.Width = args.tex_w;
        src.PlacedFootprint.Footprint.Height = args.tex_h;
        src.PlacedFootprint.Footprint.Depth = 1;
        src.PlacedFootprint.Footprint.RowPitch = 0;
        // RowPitch is filled from GetCopyableFootprints below (they must match).
        // Re-compute to keep the copy descriptor exact.
        D3D12_RESOURCE_DESC texd = tex.as<ID3D12Resource>()->GetDesc();
        D3D12_PLACED_SUBRESOURCE_FOOTPRINT tfp = {};
        device->GetCopyableFootprints(&texd, 0, 1, 0, &tfp, nullptr, nullptr, nullptr);
        src.PlacedFootprint = tfp;
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        D3D12_RESOURCE_BARRIER b = {};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition.pResource = tex.as<ID3D12Resource>();
        b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        b.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
        b.Transition.StateAfter = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        list->ResourceBarrier(1, &b);
    }

    D3D12_DESCRIPTOR_HEAP_DESC rhd = {D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
    Ptr rtv_heap;
    CHECK(device->CreateDescriptorHeap(&rhd, __uuidof(ID3D12DescriptorHeap), rtv_heap.vpp()), 7, "Create RTV heap");
    D3D12_CPU_DESCRIPTOR_HANDLE rtv = rtv_heap.as<ID3D12DescriptorHeap>()->GetCPUDescriptorHandleForHeapStart();
    D3D12_RENDER_TARGET_VIEW_DESC rtv_desc = {};
    rtv_desc.Format = rtfmt;
    rtv_desc.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2D;
    device->CreateRenderTargetView(target.as<ID3D12Resource>(), &rtv_desc, rtv);

    D3D12_VIEWPORT vp = {0, 0, 1, 1, 0, 1};
    D3D12_RECT sc = {0, 0, 1, 1};
    list->RSSetViewports(1, &vp);
    list->RSSetScissorRects(1, &sc);
    list->SetGraphicsRootSignature(rs.as<ID3D12RootSignature>());
    if (args.has_texture) {
        ID3D12DescriptorHeap* heaps[2] = {srv_heap.as<ID3D12DescriptorHeap>(),
                                          samp_heap.as<ID3D12DescriptorHeap>()};
        list->SetDescriptorHeaps(2, heaps);
        list->SetGraphicsRootDescriptorTable(0, srv_heap.as<ID3D12DescriptorHeap>()->GetGPUDescriptorHandleForHeapStart());
        list->SetGraphicsRootDescriptorTable(1, samp_heap.as<ID3D12DescriptorHeap>()->GetGPUDescriptorHandleForHeapStart());
    }
    list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
    const float zero[4] = {0, 0, 0, 0};
    list->ClearRenderTargetView(rtv, zero, 0, nullptr);
    D3D12_VERTEX_BUFFER_VIEW vbv = {vup.as<ID3D12Resource>()->GetGPUVirtualAddress(), stride * 3, stride};
    list->IASetVertexBuffers(0, 1, &vbv);
    list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    list->DrawInstanced(3, 1, 0, 0);
    {
        D3D12_RESOURCE_BARRIER b = {};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition.pResource = target.as<ID3D12Resource>();
        b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        b.Transition.StateBefore = D3D12_RESOURCE_STATE_RENDER_TARGET;
        b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
        list->ResourceBarrier(1, &b);
    }
    D3D12_TEXTURE_COPY_LOCATION cdst = {};
    cdst.pResource = rb.as<ID3D12Resource>();
    cdst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    cdst.PlacedFootprint = fp;
    D3D12_TEXTURE_COPY_LOCATION csrc = {};
    csrc.pResource = target.as<ID3D12Resource>();
    csrc.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    csrc.SubresourceIndex = 0;
    list->CopyTextureRegion(&cdst, 0, 0, 0, &csrc, nullptr);
    CHECK(list->Close(), 7, "Close");
    ID3D12CommandList* lists[] = {list};
    queue.as<ID3D12CommandQueue>()->ExecuteCommandLists(1, lists);
    CHECK(queue.as<ID3D12CommandQueue>()->Signal(fence.as<ID3D12Fence>(), 1), 7, "Signal");
    if (fence.as<ID3D12Fence>()->GetCompletedValue() < 1) {
        HANDLE ev = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (!ev) return 7;
        fence.as<ID3D12Fence>()->SetEventOnCompletion(1, ev);
        WaitForSingleObject(ev, 10000);
        CloseHandle(ev);
    }
    if (fence.as<ID3D12Fence>()->GetCompletedValue() < 1) {
        std::fprintf(stderr, "FAIL GPU timeout\n");
        return 7;
    }

    void* mapped = nullptr;
    D3D12_RANGE read_range = {0, 16};
    CHECK(rb.as<ID3D12Resource>()->Map(0, &read_range, &mapped), 7, "Map readback");
    if (!write_file(args.out.c_str(), mapped, 16)) {
        std::fprintf(stderr, "FAIL cannot write %s\n", args.out.c_str());
        return 7;
    }
    rb.as<ID3D12Resource>()->Unmap(0, nullptr);
    std::printf("{\"ok\":true,\"warp\":%s,\"texture\":%s}\n",
                args.warp ? "true" : "false", args.has_texture ? "true" : "false");
    return 0;
}
