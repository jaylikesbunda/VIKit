// test_logical_graphics.cpp -- real graphics pipeline witness for the
// Space 0..8 logical binder.
//
//   test_logical_graphics <cache-dir> [--warp]
//
// Builds a graphics PSO per cached --logical-hlsl pixel shader (same VS for
// all: SV_VertexID fullscreen triangle, no VB, no resources), binds the
// binder's unified root signature through devicex_logical_bind_graphics on a
// native direct list, draws into a 32x32 RGBA8 target and reads it back.  A
// pair passes when every pixel of the draw byte-matches the expected
// {32,128,224,a} seeded texel and the debug layer recorded zero errors.
// Synthetic resource/data inputs only; the cached shaders run unmodified.

#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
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

template <typename T> void release(T*& p) { if (p) { p->Release(); p = nullptr; } }

std::string hr_text(HRESULT hr) {
    char buf[24];
    std::snprintf(buf, sizeof(buf), "0x%08lx", (unsigned long)hr);
    return buf;
}

std::vector<uint8_t> load_blob(const std::string& path) {
    std::ifstream f(path, std::ios::binary);
    if (!f) return {};
    f.seekg(0, std::ios::end);
    const std::streamoff n = f.tellg();
    if (n <= 0) return {};
    f.seekg(0, std::ios::beg);
    std::vector<uint8_t> out((size_t)n);
    if (n > 0) f.read((char*)out.data(), n);
    if (!f && n > 0) return {};
    return out;
}

/* ---- device ------------------------------------------------------------ */

ID3D12Device* make_device(bool warp) {
    IDXGIFactory4* factory = nullptr;
    if (FAILED(CreateDXGIFactory1(__uuidof(IDXGIFactory4), (void**)&factory)))
        return nullptr;
    IDXGIAdapter* adapter = nullptr;
    if (warp) {
        IDXGIFactory6* f6 = nullptr;
        if (SUCCEEDED(factory->QueryInterface(__uuidof(IDXGIFactory6), (void**)&f6)) && f6) {
            if (FAILED(f6->EnumWarpAdapter(__uuidof(IDXGIAdapter), (void**)&adapter)))
                adapter = nullptr;
            f6->Release();
        }
        if (!adapter) {
            std::fprintf(stderr, "EnumWarpAdapter failed; refusing to use the default adapter\n");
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
    DXGI_ADAPTER_DESC desc = {};
    adapter->GetDesc(&desc);
    std::printf("adapter: %ls\n", desc.Description);
    ID3D12Device* device = nullptr;
    HRESULT hr = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0,
                                   kIID_ID3D12Device, (void**)&device);
    release(adapter);
    release(factory);
    if (FAILED(hr)) {
        std::fprintf(stderr, "D3D12CreateDevice %s\n", hr_text(hr).c_str());
        return nullptr;
    }
    return device;
}

/* ---- debug layer / infoqueue ------------------------------------------- */

ID3D12InfoQueue* g_queue = nullptr;

uint32_t drain_errors(const char* tag) {
    if (!g_queue) return 0;
    uint32_t errors = 0, warnings = 0;
    const UINT64 n = g_queue->GetNumStoredMessagesAllowedByRetrievalFilter();
    for (UINT64 i = 0; i < n; ++i) {
        SIZE_T len = 0;
        g_queue->GetMessage(i, nullptr, &len);
        std::vector<char> buf(len);
        auto* msg = (D3D12_MESSAGE*)buf.data();
        if (FAILED(g_queue->GetMessage(i, msg, &len))) continue;
        if (msg->Severity <= D3D12_MESSAGE_SEVERITY_ERROR) {
            ++errors;
            std::printf("  [%s][error] %s\n", tag, msg->pDescription);
        } else if (msg->Severity == D3D12_MESSAGE_SEVERITY_WARNING) {
            ++warnings;
            std::printf("  [%s][warn] %s\n", tag, msg->pDescription);
        }
    }
    g_queue->ClearStoredMessages();
    if (warnings) std::printf("  [%s] debug warnings: %u\n", tag, warnings);
    return errors;
}

/* ---- submit helpers ------------------------------------------------------ */

struct Submit {
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* alloc = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    uint64_t value = 0;

    bool init(ID3D12Device* device) {
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        if (FAILED(device->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue),
                                              (void**)&queue)) ||
            FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                  __uuidof(ID3D12CommandAllocator),
                                                  (void**)&alloc)) ||
            FAILED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc,
                                             nullptr, __uuidof(ID3D12GraphicsCommandList),
                                             (void**)&list)) ||
            FAILED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE,
                                       __uuidof(ID3D12Fence), (void**)&fence)))
            return false;
        list->Close();
        event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (!event) return false;
        return SUCCEEDED(list->Reset(alloc, nullptr));
    }
    bool run() {
        HRESULT hr = list->Close();
        if (FAILED(hr)) { std::printf("list->Close %s\n", hr_text(hr).c_str()); return false; }
        ID3D12CommandList* l = list;
        queue->ExecuteCommandLists(1, &l);
        queue->Signal(fence, ++value);
        if (fence->GetCompletedValue() < value) {
            fence->SetEventOnCompletion(value, event);
            if (WaitForSingleObject(event, 30000) != WAIT_OBJECT_0) return false;
        }
        alloc->Reset();
        list->Reset(alloc, nullptr);
        return true;
    }
    void fini() {
        release(queue); release(alloc); release(list); release(fence);
        if (event) { CloseHandle(event); event = nullptr; }
    }
};

D3D12_HEAP_PROPERTIES heap_props(D3D12_HEAP_TYPE type) {
    D3D12_HEAP_PROPERTIES hp = {};
    hp.Type = type;
    hp.CreationNodeMask = 1;
    hp.VisibleNodeMask = 1;
    return hp;
}

/* ---- guest descriptor words (same authored SQ_IMG layout as the tests) -- */

void tdesc_words(uint64_t base, uint32_t w, uint32_t h, uint32_t out[8]) {
    const uint32_t wm1 = w - 1u, hm1 = h - 1u;
    out[0] = (uint32_t)(base & 0xFFFFFFFFull);
    out[1] = (uint32_t)((base >> 32) & 0xFFull) | (56u << 20) | ((wm1 & 3u) << 30);
    out[2] = (wm1 >> 2) | (hm1 << 14);
    out[3] = (1u << 3) | (2u << 6) | (3u << 9) | (9u << 28);
    out[4] = out[5] = out[6] = out[7] = 0;
}

/* Per-pair fixture: one mapped guest page (heap slot 0 after va_clear) filled
 * with authored bytes, %user_data pointing the stages at it.  fixture 0 is
 * the legacy zeroed state shared by the original three pairs. */
bool seed_fixture(devicex_logical_binder* binder, int fixture,
                  const uint32_t tdesc[8], const char* name) {
    constexpr uint32_t kGuestPage = 0x50000000u;
    devicex_logical_va_clear(binder);
    if (fixture != 0) {
        devicex_logical_va_range r = {kGuestPage, 0x4000};
        if (devicex_logical_va_publish(binder, &r, 1) != 1) {
            std::printf("pair %-19s FAIL: va_publish refused\n", name);
            return false;
        }
    }
    auto* heap = static_cast<unsigned char*>(devicex_logical_va_heap_ptr(binder));
    auto put = [&](uint32_t off, const auto& value) {
        std::memcpy(heap + off, &value, sizeof(value));
    };
    uint32_t user[DEVICEX_LOGICAL_USER_DWORDS] = {};
    std::memset(heap, 0, (size_t)devicex_logical_va_heap_bytes(binder));
    const float ident[16] = {1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1};
    switch (fixture) {
    case 1: { /* EarlyLive: VS vertex fetch records, s8 = fetch-table VA */
        user[8] = kGuestPage + 0x1000;
        put(0x1000, (0x100u << 7) | (12u << 3) | 3u);
        put(0x100c, (0x180u << 7) | (16u << 3) | 4u);
        const float pos[9] = {-1,-1,0, 3,-1,0, -1,3,0};
        const float col[4] = {0.25f, 0.5f, 0.75f, 1.0f};
        std::memcpy(heap + 0x1100, pos, sizeof(pos));
        std::memcpy(heap + 0x1180, col, sizeof(col));
        break;
    }
    case 2: { /* ImGui: s8 = CPU table, s9 = vertex-fetch data */
        user[8] = kGuestPage + 0x1000;
        user[9] = kGuestPage + 0x2000;
        put(0x2000, (0x100u << 7) | (8u << 3) | 2u);
        put(0x2004, (0x180u << 7) | (4u << 3) | 4u);
        put(0x200c, (0x1c0u << 7) | (8u << 3) | 2u);
        const float pos[6] = {-1,-1, 3,-1, -1,3};
        const uint32_t rgba[3] = {0xffffffffu, 0xffffffffu, 0xffffffffu};
        const float uv[6] = {0.5f,0.5f, 0.5f,0.5f, 0.5f,0.5f};
        std::memcpy(heap + 0x2100, pos, sizeof(pos));
        std::memcpy(heap + 0x2180, rgba, sizeof(rgba));
        std::memcpy(heap + 0x21c0, uv, sizeof(uv));
        std::memcpy(heap + 0x1000, tdesc, 32);          /* texture T# at table+0 */
        const uint32_t buf[4] = {kGuestPage + 0x3000, 0, 0xffffffffu, 0x11014facu};
        std::memcpy(heap + 0x1020, buf, sizeof(buf));   /* matrix buffer at +0x20 */
        std::memcpy(heap + 0x3000, ident, sizeof(ident));
        break;
    }
    case 3: { /* Bink: s8 = CPU table shared by VS and PS */
        user[8] = kGuestPage + 0x1000;
        const uint32_t m1[4] = {kGuestPage + 0x2000, 0, 0xffffffffu, 0x11014facu};
        const uint32_t m2[4] = {kGuestPage + 0x2400, 0, 0xffffffffu, 0x11014facu};
        const uint32_t cv[4] = {kGuestPage + 0x2800, 0, 0xffffffffu, 0x11014facu};
        std::memcpy(heap + 0x1000, m1, sizeof(m1));
        std::memcpy(heap + 0x10c0, m2, sizeof(m2));
        std::memcpy(heap + 0x10e0, cv, sizeof(cv));
        for (uint32_t off = 0x1020; off <= 0x10a0; off += 0x20)
            std::memcpy(heap + off, tdesc, 32);         /* neutral T# planes */
        std::memcpy(heap + 0x2000, ident, sizeof(ident));
        std::memcpy(heap + 0x2560, ident, sizeof(ident)); /* matrix2 *buffer*+0x160 */
        put(0x2800, 0.5f);                              /* Y coefficient */
        const float bias[4] = {0.25f, 0.5f, 0.75f, 0.0f};
        const float ones[4] = {1.0f, 1.0f, 1.0f, 1.0f};
        const float zero4[4] = {0.0f, 0.0f, 0.0f, 0.0f};
        std::memcpy(heap + 0x2820, bias, sizeof(bias)); /* RGB additive bias */
        std::memcpy(heap + 0x2860, ones, sizeof(ones)); /* UV constant */
        std::memcpy(heap + 0x2870, zero4, sizeof(zero4));/* disable 3D LUT */
        put(0x2890, 1.0f);                              /* alpha scale */
        break;
    }
    default:
        break;
    }
    HRESULT hr = devicex_logical_user_data(binder, user, DEVICEX_LOGICAL_USER_DWORDS);
    if (FAILED(hr)) {
        std::printf("pair %-19s FAIL: user_data %s\n", name, hr_text(hr).c_str());
        return false;
    }
    hr = devicex_logical_va_heap_commit(binder);
    if (FAILED(hr)) {
        std::printf("pair %-19s FAIL: va_heap_commit %s\n", name, hr_text(hr).c_str());
        return false;
    }
    return true;
}

} // namespace

int main(int argc, char** argv) {
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    if (argc < 2) {
        std::printf("usage: test_logical_graphics <cache-dir> [--warp]\n");
        return 2;
    }
    const std::string dir = argv[1];
    const bool warp = argc > 2 && std::string(argv[2]) == "--warp";
    int failed = 0;

    ID3D12Debug* debug = nullptr;
    if (SUCCEEDED(D3D12GetDebugInterface(kIID_ID3D12Debug, (void**)&debug)) && debug) {
        debug->EnableDebugLayer();
        std::printf("debug-layer: active\n");
    } else {
        std::printf("debug-layer: unavailable -- aborting witness\n");
        return 3;
    }

    ID3D12Device* device = make_device(warp);
    if (!device) { release(debug); return 3; }
    if (FAILED(device->QueryInterface(kIID_ID3D12InfoQueue, (void**)&g_queue)) || !g_queue) {
        std::printf("infoqueue: unavailable -- aborting\n");
        release(debug); release(device); return 3;
    }

    /* Binder: raw space-7 views (the modules declare ByteAddressBuffer
     * resources) and the small 16 MiB %va_heap window. */
    devicex_logical_binder* binder = nullptr;
    {
        devicex_logical_desc bd = {};
        bd.struct_size = sizeof(bd);
        bd.version = DEVICEX_LOGICAL_DESC_VERSION;
        bd.va_heap_bytes = DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES;
        bd.view_flags = DEVICEX_LOGICAL_VIEW_RAW_SPACE7;
        HRESULT hr = devicex_logical_create(device, &bd, &binder);
        if (FAILED(hr) || !binder) {
            std::printf("devicex_logical_create %s\n", hr_text(hr).c_str());
            release(g_queue); release(debug); release(device); return 3;
        }
    }

    Submit submit;
    if (!submit.init(device)) { std::printf("submit init failed\n"); return 3; }

    /* ---- shared synthetic inputs -------------------------------------- */
    /* 4x4 RGBA8 texture, every texel {32,128,224,255}, uploaded through a
     * 256-pitched upload buffer, then PIXEL|NON_PIXEL_SHADER_RESOURCE. */
    const uint32_t kTexW = 4, kTexH = 4;
    ID3D12Resource* texture = nullptr;
    ID3D12Resource* upload = nullptr;
    ID3D12Resource* rt = nullptr;
    ID3D12Resource* readback = nullptr;
    ID3D12Resource* vb = nullptr;
    ID3D12DescriptorHeap* rtv_heap = nullptr;
    {
        D3D12_HEAP_PROPERTIES hp = heap_props(D3D12_HEAP_TYPE_DEFAULT);
        D3D12_RESOURCE_DESC td = {};
        td.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        td.Width = kTexW; td.Height = kTexH; td.DepthOrArraySize = 1;
        td.MipLevels = 1; td.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        td.SampleDesc.Count = 1;
        if (FAILED(device->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &td,
                    D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
                    __uuidof(ID3D12Resource), (void**)&texture)))
            { std::printf("texture create failed\n"); failed = 1; goto done; }

        D3D12_RESOURCE_DESC rd = {};
        rd.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        rd.Width = 32; rd.Height = 32; rd.DepthOrArraySize = 1;
        rd.MipLevels = 1; rd.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        rd.SampleDesc.Count = 1; rd.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        if (FAILED(device->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &rd,
                    D3D12_RESOURCE_STATE_RENDER_TARGET, nullptr,
                    __uuidof(ID3D12Resource), (void**)&rt)))
            { std::printf("rt create failed\n"); failed = 1; goto done; }

        D3D12_HEAP_PROPERTIES up = heap_props(D3D12_HEAP_TYPE_UPLOAD);
        D3D12_RESOURCE_DESC ub = {};
        ub.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        ub.Width = 256 * kTexH; ub.Height = 1; ub.DepthOrArraySize = 1;
        ub.MipLevels = 1; ub.Format = DXGI_FORMAT_UNKNOWN;
        ub.SampleDesc.Count = 1; ub.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        if (FAILED(device->CreateCommittedResource(&up, D3D12_HEAP_FLAG_NONE, &ub,
                    D3D12_RESOURCE_STATE_GENERIC_READ, nullptr,
                    __uuidof(ID3D12Resource), (void**)&upload)))
            { std::printf("upload create failed\n"); failed = 1; goto done; }
        {
            uint8_t* p = nullptr;
            if (FAILED(upload->Map(0, nullptr, (void**)&p)) || !p) {
                std::printf("upload map failed\n");
                failed = 1;
                goto done;
            }
            const uint8_t px[4] = {32, 128, 224, 255};
            for (uint32_t y = 0; y < kTexH; ++y)
                for (uint32_t x = 0; x < kTexW; ++x)
                    std::memcpy(p + y * 256 + x * 4, px, 4);
            upload->Unmap(0, nullptr);
        }

        D3D12_HEAP_PROPERTIES rb = heap_props(D3D12_HEAP_TYPE_READBACK);
        D3D12_RESOURCE_DESC rbd = ub;
        rbd.Width = 256 * 32;
        if (FAILED(device->CreateCommittedResource(&rb, D3D12_HEAP_FLAG_NONE, &rbd,
                    D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
                    __uuidof(ID3D12Resource), (void**)&readback)))
            { std::printf("readback create failed\n"); failed = 1; goto done; }

        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
        hd.NumDescriptors = 1;
        if (FAILED(device->CreateDescriptorHeap(&hd, __uuidof(ID3D12DescriptorHeap),
                                                (void**)&rtv_heap)))
            { std::printf("rtv heap failed\n"); failed = 1; goto done; }
        device->CreateRenderTargetView(rt, nullptr,
                                       rtv_heap->GetCPUDescriptorHandleForHeapStart());

        /* upload + transition */
        D3D12_TEXTURE_COPY_LOCATION dst = {}, src = {};
        dst.pResource = texture; dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        src.pResource = upload; src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        src.PlacedFootprint.Footprint.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        src.PlacedFootprint.Footprint.Width = kTexW;
        src.PlacedFootprint.Footprint.Height = kTexH;
        src.PlacedFootprint.Footprint.Depth = 1;
        src.PlacedFootprint.Footprint.RowPitch = 256;
        submit.list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        D3D12_RESOURCE_BARRIER bar = {};
        bar.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        bar.Transition.pResource = texture;
        bar.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
        bar.Transition.StateAfter = (D3D12_RESOURCE_STATES)(
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE |
            D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        submit.list->ResourceBarrier(1, &bar);
        if (!submit.run()) { std::printf("texture upload submit failed\n"); failed = 1; goto done; }
    }

    /* Publish the T#/S# once; every pair shares them (misses fall back to
     * index 0 = this texture / s1).  %user_data / %va_heap are seeded per
     * pair by seed_fixture because the fixtures overwrite them. */
    uint32_t tw[8], sw[4];
    {
        char why[160] = {};
        tdesc_words(0x10000000ull, kTexW, kTexH, tw);
        devicex_xdesc_tdesc td = {};
        if (devicex_xdesc_decode_tdesc(tw, &td) != 1) {
            std::printf("FAIL: authored T# does not decode\n");
            failed = 1; goto done;
        }
        /* reg 0 is the legitimate fallback slot: desc_map misses resolve to
         * index 0 = this view.  Also publish at t1 for a nonzero entry. */
        const uint32_t idx0 =
            devicex_logical_image(binder, 0, 0, &td, tw, texture, why, sizeof(why));
        if (why[0] != '\0') {
            std::printf("FAIL: t0 publish refused: %s\n", why);
            failed = 1; goto done;
        }
        why[0] = '\0';
        const uint32_t idx1 =
            devicex_logical_image(binder, 0, 1, &td, tw, texture, why, sizeof(why));
        if (idx1 == 0 || why[0] != '\0') {
            std::printf("FAIL: t1 publish refused: %s\n", why);
            failed = 1; goto done;
        }
        std::printf("publish: t0 -> %u (fallback), t1 -> %u\n", idx0, idx1);

        /* S# at register 1: clamp u/v/w, max LOD, point filter. */
        sw[0] = 2u | (2u << 3) | (2u << 6);
        sw[1] = 0xfffu << 12;
        sw[2] = 0; sw[3] = 0;
        if (devicex_logical_publish_sdesc(binder, 0, 1, sw, why, sizeof(why)) != 1) {
            std::printf("FAIL: s1 publish refused: %s\n", why);
            failed = 1; goto done;
        }
    }

    /* Upload-heap vertex buffer for the one pair (Bink) that takes real IA
     * input: 3 verts x {pos4, uv4, rgba4}, stride 48. */
    {
        D3D12_HEAP_PROPERTIES up = heap_props(D3D12_HEAP_TYPE_UPLOAD);
        D3D12_RESOURCE_DESC vbd = {};
        vbd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        vbd.Width = 256; vbd.Height = 1; vbd.DepthOrArraySize = 1;
        vbd.MipLevels = 1; vbd.Format = DXGI_FORMAT_UNKNOWN;
        vbd.SampleDesc.Count = 1; vbd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        if (FAILED(device->CreateCommittedResource(&up, D3D12_HEAP_FLAG_NONE, &vbd,
                    D3D12_RESOURCE_STATE_GENERIC_READ, nullptr,
                    __uuidof(ID3D12Resource), (void**)&vb)))
            { std::printf("vb create failed\n"); failed = 1; goto done; }
        uint8_t* p = nullptr;
        if (FAILED(vb->Map(0, nullptr, (void**)&p)) || !p)
            { std::printf("vb map failed\n"); failed = 1; goto done; }
        const float v[3][12] = {
            {-1,-1,0,1, 0.5f,0.5f,0,1, 1,1,1,1},
            { 3,-1,0,1, 0.5f,0.5f,0,1, 1,1,1,1},
            {-1, 3,0,1, 0.5f,0.5f,0,1, 1,1,1,1},
        };
        std::memcpy(p, v, sizeof(v));
        vb->Unmap(0, nullptr);
    }

    /* ---- per-pair draws ------------------------------------------------- */
    {
        struct Case {
            const char* name;
            const char* vs;
            const char* ps;
            int fixture;      /* seed_fixture mode */
            bool layout;      /* IA input layout + vertex buffer */
        };
        const char* kVsFull =
            "b3bf55e365a05de6d6d61aacc5a311715a02f28a6e1ad2620cf2e7375b5b410b";
        const Case cases[] = {
            {"TexCopy",           kVsFull, "2c9526af45fe53fcc4a01a8551e6795b7608347b70669f06aac960c02705293c", 0, false},
            {"Downsample",        kVsFull, "67f4b6afc9bf9684c87b1065a61790a3babacb5c2c8fedb399eb5535d0d83cea", 0, false},
            {"FreezeFrameOverlay",kVsFull, "eb5d391eefb092c948c45b6e7f225e47c6133e0eb4cd32b3440b0387d681f6be", 0, false},
            {"EarlyLive",  "b8cf427a7b494ca038f9b359f78fd9abc8713b9b7e62a8c4d94f6ba358e5cbd5",
                                   "1e166e11756c5ecc876432d0b0abf7b23eb31bd9a6158958836d29baaee69c48", 1, false},
            {"ImGui",      "f49620b16ed76bf9b7a3b4167e684db3f3595cb1e9e677c0ee907da0a3391d29",
                                   "086d7766c0caac50e972cfd0a9c85e3629a92ddc12e487b8fb0ba13cf2f2337b", 2, false},
            {"Bink",       "ed859f5587d757c448fc849c58ae3ecab3207a422679d5d7ca44e0179bd285dc",
                                   "11c4cc2a9bb91757f1f722aed7d8350c0e10fa95f3774aab60a56ad580b5e78c", 3, true},
        };
        static const D3D12_INPUT_ELEMENT_DESC kIaLayout[] = {
            {"TEXCOORD", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0,
             D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
            {"TEXCOORD", 1, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 16,
             D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
            {"TEXCOORD", 2, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 32,
             D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        };

        for (size_t pi = 0; pi < sizeof(cases) / sizeof(cases[0]); ++pi) {
            const Case& c = cases[pi];
            const std::string tag = c.name;
            std::printf("step: pair %s\n", tag.c_str());
            std::vector<uint8_t> vs = load_blob(dir + "/" + c.vs + ".dxil");
            std::vector<uint8_t> ps = load_blob(dir + "/" + c.ps + ".dxil");
            if (vs.empty() || ps.empty()) {
                std::printf("pair %-19s FAIL: no blob\n", tag.c_str());
                failed = 1;
                continue;
            }
            if (!seed_fixture(binder, c.fixture, tw, tag.c_str())) {
                failed = 1;
                continue;
            }
            if (drain_errors("pre")) failed = 1;

            D3D12_GRAPHICS_PIPELINE_STATE_DESC pd = {};
            pd.pRootSignature = (ID3D12RootSignature*)devicex_logical_root_signature(binder);
            pd.VS.pShaderBytecode = vs.data(); pd.VS.BytecodeLength = vs.size();
            pd.PS.pShaderBytecode = ps.data(); pd.PS.BytecodeLength = ps.size();
            pd.SampleMask = UINT_MAX;
            pd.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
            pd.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
            pd.RasterizerState.DepthClipEnable = TRUE;
            pd.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
            pd.DepthStencilState.DepthEnable = FALSE;
            pd.DepthStencilState.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ALL;
            pd.DepthStencilState.DepthFunc = D3D12_COMPARISON_FUNC_LESS_EQUAL;
            pd.DepthStencilState.StencilReadMask = D3D12_DEFAULT_STENCIL_READ_MASK;
            pd.DepthStencilState.StencilWriteMask = D3D12_DEFAULT_STENCIL_WRITE_MASK;
            pd.DepthStencilState.FrontFace.StencilFunc = D3D12_COMPARISON_FUNC_ALWAYS;
            pd.DepthStencilState.FrontFace.StencilFailOp = D3D12_STENCIL_OP_KEEP;
            pd.DepthStencilState.FrontFace.StencilDepthFailOp = D3D12_STENCIL_OP_KEEP;
            pd.DepthStencilState.FrontFace.StencilPassOp = D3D12_STENCIL_OP_KEEP;
            pd.DepthStencilState.BackFace = pd.DepthStencilState.FrontFace;
            pd.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
            pd.NumRenderTargets = 1;
            pd.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
            pd.SampleDesc.Count = 1;
            pd.NodeMask = 0;
            if (c.layout) {
                pd.InputLayout.pInputElementDescs = kIaLayout;
                pd.InputLayout.NumElements = 3;
            }

            ID3D12PipelineState* pso = nullptr;
            HRESULT phr = device->CreateGraphicsPipelineState(
                &pd, __uuidof(ID3D12PipelineState), (void**)&pso);
            uint32_t errors = drain_errors(tag.c_str());
            if (FAILED(phr) || !pso) {
                std::printf("pair %-19s PSO %s errors=%u -- cannot draw\n",
                            tag.c_str(), hr_text(phr).c_str(), errors);
                failed = 1;
                continue;
            }

            const D3D12_CPU_DESCRIPTOR_HANDLE rtv =
                rtv_heap->GetCPUDescriptorHandleForHeapStart();
            const float zero[4] = {0, 0, 0, 0};
            submit.list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
            submit.list->ClearRenderTargetView(rtv, zero, 0, nullptr);
            D3D12_VIEWPORT vp = {0, 0, 32, 32, 0, 1};
            D3D12_RECT sc = {0, 0, 32, 32};
            submit.list->RSSetViewports(1, &vp);
            submit.list->RSSetScissorRects(1, &sc);
            submit.list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            HRESULT bhr = devicex_logical_bind_graphics(binder, submit.list);
            if (FAILED(bhr)) {
                std::printf("pair %-19s bind_graphics %s\n", tag.c_str(),
                            hr_text(bhr).c_str());
                release(pso);
                failed = 1;
                continue;
            }
            submit.list->SetPipelineState(pso);
            if (c.layout) {
                D3D12_VERTEX_BUFFER_VIEW vbv = {};
                vbv.BufferLocation = vb->GetGPUVirtualAddress();
                vbv.SizeInBytes = 3 * 48;
                vbv.StrideInBytes = 48;
                submit.list->IASetVertexBuffers(0, 1, &vbv);
            }
            submit.list->DrawInstanced(3, 1, 0, 0);
            D3D12_RESOURCE_BARRIER bar = {};
            bar.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            bar.Transition.pResource = rt;
            bar.Transition.StateBefore = D3D12_RESOURCE_STATE_RENDER_TARGET;
            bar.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
            submit.list->ResourceBarrier(1, &bar);
            D3D12_TEXTURE_COPY_LOCATION dst = {}, src = {};
            dst.pResource = readback;
            dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
            dst.PlacedFootprint.Footprint.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
            dst.PlacedFootprint.Footprint.Width = 32;
            dst.PlacedFootprint.Footprint.Height = 32;
            dst.PlacedFootprint.Footprint.Depth = 1;
            dst.PlacedFootprint.Footprint.RowPitch = 256;
            src.pResource = rt; src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
            submit.list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
            const bool ran = submit.run();
            errors += drain_errors(tag.c_str());
            const HRESULT removed = device->GetDeviceRemovedReason();
            if (!ran || removed != S_OK) {
                std::printf("pair %-19s draw failed ran=%d removed=%s errors=%u\n",
                            tag.c_str(), (int)ran, hr_text(removed).c_str(), errors);
                release(pso);
                failed = 1;
                continue;
            }
            release(pso);

            /* restore RT state for the next pair */
            bar.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_SOURCE;
            bar.Transition.StateAfter = D3D12_RESOURCE_STATE_RENDER_TARGET;
            submit.list->ResourceBarrier(1, &bar);
            if (!submit.run()) { failed = 1; break; }
            errors += drain_errors(tag.c_str());

            uint32_t nonblack = 0, exact = 0;
            const uint8_t expected[4] = {32, 128, 224,
                                         static_cast<uint8_t>(pi == 2 ? 0 : 255)};
            uint8_t center[4] = {};
            {
                D3D12_RANGE range = {0, 256 * 32};
                const uint8_t* p = nullptr;
                if (FAILED(readback->Map(0, &range, (void**)&p))) {
                    std::printf("pair %-19s readback map failed\n", tag.c_str());
                    failed = 1;
                    continue;
                }
                for (uint32_t i = 0; i < 32 * 32; ++i) {
                    const uint8_t* px = p + (i / 32) * 256 + (i % 32) * 4;
                    if (px[0] || px[1] || px[2]) ++nonblack;
                    if (std::memcmp(px, expected, sizeof(expected)) == 0) ++exact;
                }
                std::memcpy(center, p + 16 * 256 + 16 * 4, 4);
                readback->Unmap(0, nullptr);
            }
            const bool pass = pi < 3 ? (exact == 32 * 32 && errors == 0)
                                     : (nonblack > 0 && errors == 0);
            std::printf("pair %-19s pso=%s nonblack=%u/1024 exact=%u/1024 "
                        "center=%02x%02x%02x%02x errors=%u -> %s\n",
                        tag.c_str(), hr_text(phr).c_str(), nonblack, exact,
                        center[0], center[1], center[2], center[3], errors,
                        pass ? "PASS" : "FAIL");
            if (!pass) failed = 1;
        }
    }

done:
    if (drain_errors("final")) failed = 1;
    {
        devicex_logical_stats st = {};
        st.struct_size = sizeof(st);
        if (binder && devicex_logical_get_stats(binder, &st))
            std::printf("stats: images=%u samplers=%u desc_entries=%u binds=%u\n",
                        st.images_created, st.samplers_created, st.desc_entries,
                        st.binds);
    }
    devicex_logical_destroy(binder);
    submit.fini();
    release(rtv_heap); release(readback); release(rt);
    release(texture); release(upload); release(vb);
    release(g_queue); release(debug); release(device);
    std::printf("result: %s\n", failed ? "FAIL" : "ok");
    return failed;
}
