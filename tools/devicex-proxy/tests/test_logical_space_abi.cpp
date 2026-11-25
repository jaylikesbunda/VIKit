// test_logical_space_abi.cpp -- witness for the extended logical root signature.
//
//   test_logical_space_abi [--warp] [--dxc <path>]
//
// The translator's documented ABI (tools/shader-translate/external-translator-HLSL.md,
// "PSO creation") declares SRV/UAV/CBV ranges for every register space 0..18.
// The binder's original twelve tables covered only part of that, so a live
// compute PSO failed with
//
//   CreateComputePipelineState: Shader UAV descriptor range
//   (BaseShaderRegister=9, NumDescriptors=1, RegisterSpace=8)
//   is not fully bound in root signature
//
// This test compiles one compute shader that touches exactly those ranges --
// a storage view at u7 space5, one at u9 space8, and the space-7 t9 SRV -- and
// checks, on a real device:
//
//   1. the binder reports the documented parameter and DWORD counts;
//   2. CreateComputePipelineState with the binder's root signature succeeds;
//   3. devicex_logical_storage_image() publishes both storage views;
//   4. a dispatch writes the expected bytes through both UAVs;
//   5. the debug layer recorded zero errors.
//
// Synthetic resource and shader inputs only; nothing here is a claim about the
// title's arithmetic or a rendered frame.

#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "devicex/devicex_logical.h"

namespace {

const GUID kIID_ID3D12Device =
    {0x189819f1, 0x1db6, 0x4b57, {0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7}};
const GUID kIID_ID3D12InfoQueue =
    {0x0742a90b, 0xc387, 0x483f, {0xb9, 0x46, 0x30, 0xa7, 0xe4, 0xe6, 0x14, 0x58}};
const GUID kIID_ID3D12Debug =
    {0x344488b7, 0x6846, 0x474b, {0xb9, 0x89, 0xf0, 0x27, 0x44, 0x82, 0x45, 0xe0}};
const GUID kIID_IDXGIFactory4 =
    {0x1bc6ea02, 0xef36, 0x464f, {0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a}};
const GUID kIID_IDXGIFactory6 =
    {0xc1b6694f, 0xff09, 0x44a9, {0xb0, 0x3c, 0x77, 0x90, 0x0a, 0x0a, 0x1d, 0x17}};

constexpr uint32_t kSide = 4;
constexpr uint32_t kPixels = kSide * kSide;

template <typename T> void release(T*& p) { if (p) { p->Release(); p = nullptr; } }

std::string hr_text(HRESULT hr) {
    char buf[24];
    std::snprintf(buf, sizeof(buf), "0x%08lx", (unsigned long)hr);
    return buf;
}

int g_failures = 0;

void check(bool ok, const char* what, const std::string& detail = std::string()) {
    std::printf("%s %s%s%s\n", ok ? "ok  " : "FAIL", what,
                detail.empty() ? "" : " -- ", detail.c_str());
    if (!ok) g_failures++;
}

/* The shader uses exactly the ranges the live CS misses named.  outB also
 * proves the space-7 t9 SRV (%va_map) still binds in the same signature. */
const char* kHlsl =
    "RWTexture2D<float4> outA : register(u7, space5);\n"
    "RWTexture2D<float4> outB : register(u9, space8);\n"
    "ByteAddressBuffer map : register(t9, space7);\n"
    "[numthreads(4,4,1)]\n"
    "void main(uint3 id : SV_DispatchThreadID) {\n"
    "    uint mask = map.Load(0);\n"
    "    outA[id.xy] = float4(0.25, 0.5, 0.75, 1.0);\n"
    "    outB[id.xy] = (mask == 0xFFFFFFFFu) ? float4(0,0,0,0)\n"
    "                                        : float4(1.0, 0.5, 0.25, 1.0);\n"
    "}\n";

std::string find_dxc(const char* forced) {
    if (forced && *forced) return forced;
    const char* env = std::getenv("DXC");
    if (env && *env) return env;
    const char* kits[] = {
        "C:\\Program Files (x86)\\Windows Kits\\10\\Bin\\10.0.26100.0\\x64\\dxc.exe",
        "C:\\Program Files (x86)\\Windows Kits\\10\\Bin\\10.0.22621.0\\x64\\dxc.exe",
        "C:\\Program Files (x86)\\Windows Kits\\10\\Bin\\10.0.19041.0\\x64\\dxc.exe",
    };
    for (const char* k : kits)
        if (GetFileAttributesA(k) != INVALID_FILE_ATTRIBUTES) return k;
    return std::string();
}

bool compile_cs(const std::string& dxc, const std::string& dir, std::string* cso) {
    std::string hlsl = dir + "\\space_abi.hlsl";
    std::string out = dir + "\\space_abi.cso";
    FILE* f = std::fopen(hlsl.c_str(), "wb");
    if (!f) return false;
    std::fwrite(kHlsl, 1, std::strlen(kHlsl), f);
    std::fclose(f);
    std::string cmd = "\"\"" + dxc + "\" -T cs_6_0 -E main -Fo \"" + out + "\" \"" + hlsl + "\"\"";
    int rc = std::system(cmd.c_str());
    if (rc != 0) return false;
    *cso = out;
    return GetFileAttributesA(out.c_str()) != INVALID_FILE_ATTRIBUTES;
}

std::vector<unsigned char> read_file(const std::string& path) {
    std::vector<unsigned char> data;
    FILE* f = std::fopen(path.c_str(), "rb");
    if (!f) return data;
    std::fseek(f, 0, SEEK_END);
    long size = std::ftell(f);
    std::fseek(f, 0, SEEK_SET);
    if (size > 0) {
        data.resize((size_t)size);
        if (std::fread(data.data(), 1, data.size(), f) != data.size()) data.clear();
    }
    std::fclose(f);
    return data;
}

ID3D12Device* create_device(bool warp) {
    IDXGIFactory4* factory = nullptr;
    HRESULT fhr = CreateDXGIFactory1(kIID_IDXGIFactory4, (void**)&factory);
    if (FAILED(fhr) || !factory) {
        std::printf("     CreateDXGIFactory1 %s\n", hr_text(fhr).c_str());
        return nullptr;
    }
    IDXGIAdapter* adapter = nullptr;
    if (warp) {
        IDXGIFactory6* f6 = nullptr;
        if (SUCCEEDED(factory->QueryInterface(kIID_IDXGIFactory6, (void**)&f6)) && f6) {
            HRESULT whr = f6->EnumWarpAdapter(IID_PPV_ARGS(&adapter));
        if (FAILED(whr)) {
            std::printf("     EnumWarpAdapter %s\n", hr_text(whr).c_str());
            adapter = nullptr;
        }
            f6->Release();
        }
        if (!adapter) {
            release(factory);
            return nullptr;
        }
    } else {
        IDXGIAdapter1* a1 = nullptr;
        if (FAILED(factory->EnumAdapters1(0, &a1)) || !a1) {
            release(factory);
            return nullptr;
        }
        adapter = a1;
    }
    DXGI_ADAPTER_DESC ad = {};
    adapter->GetDesc(&ad);
    std::printf("     adapter: %ls\n", ad.Description);
    ID3D12Device* device = nullptr;
    HRESULT hr = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, kIID_ID3D12Device,
                                   (void**)&device);
    std::printf("     D3D12CreateDevice -> %s\n", hr_text(hr).c_str());
    release(adapter);
    release(factory);
    if (FAILED(hr)) {
        std::printf("     D3D12CreateDevice %s\n", hr_text(hr).c_str());
        return nullptr;
    }
    return device;
}

ID3D12Resource* make_uav_texture(ID3D12Device* device, ID3D12Heap* heap, uint64_t offset,
                                 uint32_t* out_row_pitch) {
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = kSide;
    desc.Height = kSide;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
    desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    ID3D12Resource* res = nullptr;
    if (heap) {
        D3D12_RESOURCE_ALLOCATION_INFO info = device->GetResourceAllocationInfo(0, 1, &desc);
        if (out_row_pitch) *out_row_pitch = (uint32_t)info.SizeInBytes;
        if (FAILED(device->CreatePlacedResource(heap, offset, &desc,
                                                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                                nullptr, IID_PPV_ARGS(&res))))
            return nullptr;
    } else {
        D3D12_HEAP_PROPERTIES props = {};
        props.Type = D3D12_HEAP_TYPE_DEFAULT;
        props.CreationNodeMask = 1;
        props.VisibleNodeMask = 1;
        if (FAILED(device->CreateCommittedResource(
                &props, D3D12_HEAP_FLAG_NONE, &desc,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS, nullptr, IID_PPV_ARGS(&res))))
            return nullptr;
    }
    return res;
}

ID3D12Resource* make_readback(ID3D12Device* device, uint32_t row_pitch) {
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Width = (uint64_t)row_pitch * kSide;
    desc.Height = 1;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_UNKNOWN;
    desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    ID3D12Resource* res = nullptr;
    D3D12_HEAP_PROPERTIES props = {};
    props.Type = D3D12_HEAP_TYPE_READBACK;
    props.CreationNodeMask = 1;
    props.VisibleNodeMask = 1;
    if (FAILED(device->CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc,
                                               D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
                                               IID_PPV_ARGS(&res))))
        return nullptr;
    return res;
}

} // namespace

int main(int argc, char** argv) {
    bool warp = false;
    const char* forced_dxc = nullptr;
    for (int i = 1; i < argc; i++) {
        if (std::strcmp(argv[i], "--warp") == 0) warp = true;
        else if (std::strcmp(argv[i], "--dxc") == 0 && i + 1 < argc) forced_dxc = argv[++i];
    }

    char tmp[MAX_PATH] = {};
    GetTempPathA(MAX_PATH, tmp);
    std::string dir = std::string(tmp) + "devicex-space-abi";
    CreateDirectoryA(dir.c_str(), nullptr);

    std::string dxc = find_dxc(forced_dxc);
    check(!dxc.empty(), "dxc.exe found", dxc);
    std::string cso;
    check(!dxc.empty() && compile_cs(dxc, dir, &cso), "space-ABI compute shader compiles", cso);
    std::vector<unsigned char> code = cso.empty() ? std::vector<unsigned char>() : read_file(cso);
    check(!code.empty(), "compiled shader readable", std::to_string(code.size()) + " bytes");
    if (code.empty()) return 1;

    ID3D12Debug* debug = nullptr;
    bool debug_ok = SUCCEEDED(D3D12GetDebugInterface(kIID_ID3D12Debug, (void**)&debug)) && debug;
    if (debug_ok) debug->EnableDebugLayer();
    check(debug_ok, "debug layer enabled");
    if (!debug_ok) return 1;

    ID3D12Device* device = create_device(warp);
    check(device != nullptr, warp ? "WARP device created" : "hardware device created");
    if (!device) return 1;

    ID3D12InfoQueue* iq = nullptr;
    if (SUCCEEDED(device->QueryInterface(kIID_ID3D12InfoQueue, (void**)&iq)) && iq) {
        iq->SetBreakOnSeverity(D3D12_MESSAGE_SEVERITY_CORRUPTION, FALSE);
        iq->SetBreakOnSeverity(D3D12_MESSAGE_SEVERITY_ERROR, FALSE);
    }

    devicex_logical_desc desc = {};
    desc.struct_size = sizeof(desc);
    desc.version = DEVICEX_LOGICAL_DESC_VERSION;
    desc.va_heap_bytes = 4u * 1024u * 1024u;
    desc.view_flags = DEVICEX_LOGICAL_VIEW_RAW_SPACE7;
    devicex_logical_binder* binder = nullptr;
    HRESULT hr = devicex_logical_create(device, &desc, &binder);
    check(SUCCEEDED(hr) && binder != nullptr, "binder created", hr_text(hr));
    if (!binder) return 1;

    devicex_logical_stats stats = {};
    stats.struct_size = sizeof(stats);
    check(devicex_logical_get_stats(binder, &stats) == 1, "stats readable");
    check(stats.root_parameters == DEVICEX_LOGICAL_PARAM_COUNT,
          "root signature has the documented parameter count",
          std::to_string(stats.root_parameters));
    check(stats.root_signature_dwords <= 64u,
          "root signature stays inside the 64-DWORD budget",
          std::to_string(stats.root_signature_dwords) + " DWORDs");

    /* PSO with the binder's signature: the check that failed live. */
    D3D12_COMPUTE_PIPELINE_STATE_DESC pso_desc = {};
    pso_desc.pRootSignature = (ID3D12RootSignature*)devicex_logical_root_signature(binder);
    pso_desc.CS.pShaderBytecode = code.data();
    pso_desc.CS.BytecodeLength = code.size();
    ID3D12PipelineState* pso = nullptr;
    hr = device->CreateComputePipelineState(&pso_desc, IID_PPV_ARGS(&pso));
    check(SUCCEEDED(hr) && pso != nullptr,
          "compute PSO accepted with UAV space5/space8 and SRV space7", hr_text(hr));
    if (!pso) return 1;

    uint32_t pitch = 0;
    ID3D12Resource* tex_a = make_uav_texture(device, nullptr, 0, &pitch);
    ID3D12Resource* tex_b = make_uav_texture(device, nullptr, 0, nullptr);
    check(tex_a && tex_b, "UAV textures created");
    if (!tex_a || !tex_b) return 1;

    D3D12_RESOURCE_DESC ta = tex_a->GetDesc();
    D3D12_RESOURCE_ALLOCATION_INFO ai = device->GetResourceAllocationInfo(0, 1, &ta);
    uint32_t row_pitch = (uint32_t)ai.SizeInBytes;
    ID3D12Resource* rb_a = make_readback(device, row_pitch);
    ID3D12Resource* rb_b = make_readback(device, row_pitch);
    check(rb_a && rb_b, "readback buffers created");
    if (!rb_a || !rb_b) return 1;

    /* Publish both storage views through the new path. */
    devicex_xdesc_tdesc td = {};
    td.base_va = 0x100000000ull;
    td.format = 0;
    td.dxgi_format = (int32_t)DXGI_FORMAT_R8G8B8A8_UNORM;
    td.width = kSide;
    td.height = kSide;
    td.depth = 0;
    td.base_array = 0;
    td.base_level = 0;
    td.last_level = 0;
    td.mip_levels = 1;
    td.array_size = 1;
    td.sample_count = 1;
    td.type = 9;
    td.type_name = "2D";
    td.component_mapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    td.valid = 1;
    char why[128] = {};
    /* The 8 T# dwords a host passes; the binder only hashes them into %desc_map. */
    uint32_t tw_a[8] = {0x1234, 0, 0, 0x00004c02u, 0x0000003fu, 0, 0, 0};
    uint32_t tw_b[8] = {0x1234, 0, 0, 0x00004c02u, 0x0000003fu, 0, 0, 1};
    uint32_t idx_a = devicex_logical_storage_image(binder, 5u, 7u, &td, tw_a, tex_a, why,
                                                   sizeof(why));
    /* u7 is array element 0, which the ABI also uses for a miss: an empty
     * `why` is the success signal there. */
    check(why[0] == 0, "UAV space5 u7 published (array element 0)", why);
    uint32_t idx_b = devicex_logical_storage_image(binder, 8u, 9u, &td, tw_b, tex_b, why,
                                                   sizeof(why));
    check(idx_b != 0 && why[0] == 0, "UAV space8 u9 published (element 9)", why);
    if (why[0] != 0) return 1;

    ID3D12CommandQueue* queue = nullptr;
    D3D12_COMMAND_QUEUE_DESC qd = {};
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    check(SUCCEEDED(device->CreateCommandQueue(&qd, IID_PPV_ARGS(&queue))), "direct queue created");
    ID3D12CommandAllocator* alloc = nullptr;
    check(SUCCEEDED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                   IID_PPV_ARGS(&alloc))),
          "allocator created");
    ID3D12GraphicsCommandList* list = nullptr;
    check(SUCCEEDED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc, pso,
                                              IID_PPV_ARGS(&list))),
          "command list created");
    if (!queue || !alloc || !list) return 1;

    hr = devicex_logical_bind(binder, list, 0u);
    check(SUCCEEDED(hr), "binder tables bound on the compute list", hr_text(hr));
    list->SetPipelineState(pso);
    list->Dispatch(kSide / 4, kSide / 4, 1);

    D3D12_RESOURCE_BARRIER b = {};
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    b.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
    b.Transition.pResource = tex_a;
    list->ResourceBarrier(1, &b);
    b.Transition.pResource = tex_b;
    list->ResourceBarrier(1, &b);
    D3D12_TEXTURE_COPY_LOCATION src = {};
    src.pResource = tex_a;
    src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    D3D12_TEXTURE_COPY_LOCATION dst = {};
    dst.pResource = rb_a;
    dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    dst.PlacedFootprint.Footprint.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    dst.PlacedFootprint.Footprint.Width = kSide;
    dst.PlacedFootprint.Footprint.Height = kSide;
    dst.PlacedFootprint.Footprint.Depth = 1;
    dst.PlacedFootprint.Footprint.RowPitch = row_pitch;
    list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
    src.pResource = tex_b;
    dst.pResource = rb_b;
    list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
    hr = list->Close();
    check(SUCCEEDED(hr), "command list closed", hr_text(hr));

    queue->ExecuteCommandLists(1, (ID3D12CommandList* const*)&list);
    ID3D12Fence* fence = nullptr;
    HANDLE event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
    uint64_t value = 0;
    if (SUCCEEDED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)))) {
        queue->Signal(fence, 1);
        fence->SetEventOnCompletion(1, event);
        WaitForSingleObject(event, 30000);
        value = fence->GetCompletedValue();
    }
    check(value >= 1, "dispatch completed", std::to_string(value));

    const uint8_t expect_a[4] = {0x40, 0x80, 0xbf, 0xff};
    const uint8_t expect_b[4] = {0xff, 0x80, 0x40, 0xff};
    uint32_t mismatches = 0;
    for (int which = 0; which < 2; which++) {
        ID3D12Resource* rb = which ? rb_b : rb_a;
        const uint8_t* expect = which ? expect_b : expect_a;
        void* mapped = nullptr;
        if (FAILED(rb->Map(0, nullptr, &mapped)) || !mapped) { mismatches += kPixels; continue; }
        {
            const unsigned char* first = (const unsigned char*)mapped;
            std::printf("     %s texel0: %02x %02x %02x %02x (expect %02x %02x %02x %02x)\n",
                        which ? "space8" : "space5", first[0], first[1], first[2], first[3],
                        expect[0], expect[1], expect[2], expect[3]);
        }
        for (uint32_t y = 0; y < kSide; y++) {
            const uint8_t* row = (const uint8_t*)mapped + (size_t)y * row_pitch;
            for (uint32_t x = 0; x < kSide; x++) {
                const uint8_t* got = row + x * 4u;
                /* A float->UNORM8 conversion may round or truncate at .5 (WARP
                 * rounds, some GPUs truncate), so allow one code point. */
                bool same = true;
                for (int c = 0; c < 4; c++) {
                    int d = (int)got[c] - (int)expect[c];
                    if (d < -1 || d > 1) same = false;
                }
                if (!same) mismatches++;
            }
        }
        rb->Unmap(0, nullptr);
    }
    check(mismatches == 0, "both storage views hold the written texels",
          std::to_string(kPixels * 2 - mismatches) + "/" + std::to_string(kPixels * 2) + " match");

    UINT64 errors = 0;
    if (iq) {
        UINT64 stored = iq->GetNumStoredMessages();
        for (UINT64 i = 0; i < stored; i++) {
            SIZE_T size = 0;
            if (FAILED(iq->GetMessage(i, nullptr, &size)) || !size) continue;
            D3D12_MESSAGE* m = (D3D12_MESSAGE*)std::malloc(size);
            if (!m) continue;
            if (SUCCEEDED(iq->GetMessage(i, m, &size)) &&
                m->Severity == D3D12_MESSAGE_SEVERITY_ERROR) {
                errors++;
                if (errors <= 4)
                    std::printf("     debug error id=%d: %s\n", (int)m->ID,
                                m->pDescription ? m->pDescription : "");
            }
            std::free(m);
        }
    }
    check(errors == 0, "debug layer recorded zero errors", std::to_string(errors));

    release(list);
    release(alloc);
    release(queue);
    release(rb_a);
    release(rb_b);
    release(tex_a);
    release(tex_b);
    release(pso);
    release(iq);
    if (debug) release(debug);
    if (fence) release(fence);
    if (event) CloseHandle(event);
    devicex_logical_destroy(binder);
    release(device);

    std::printf("\n%s (%d failure%s)\n", g_failures ? "FAILED" : "PASSED", g_failures,
                g_failures == 1 ? "" : "s");
    return g_failures ? 1 : 0;
}
