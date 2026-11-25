// d3d12_logical.cpp -- run one `--logical-hlsl` compute module through the real
// Space 0..7 binder (tools/devicex-proxy/src/devicex_logical.cpp) on a D3D12
// device (RTX 3060 or WARP) and dump the %va_heap window.
//
// The module's descriptor ABI (see tools/shader-translate/external-translator-HLSL.md) is
// space 7 t9 %va_map / u10 %va_heap / u11 %user_data.  A shipped compute
// program loads its V# from a guest VA in user data, then dereferences the V#'s
// base VA.  This runner:
//   1. publishes the descriptor-table page and the destination page into
//      %va_map (each gets the next 4 MiB %va_heap slot);
//   2. writes a V# (base = the destination VA) at the descriptor page;
//   3. seeds the destination page with --seed (the strict run's input);
//   4. sets %user_data s4/s5 to the descriptor VA;
//   5. creates the PSO with the binder's unified root signature, binds the
//      tables, dispatches and reads %va_heap back.
//
// Exit codes: 0 ok, 2 usage, 3 device, 4 binder, 5 PSO, 6 dispatch/readback.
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

#include "devicex/devicex_logical.h"

namespace {

constexpr uint32_t kPageBytes = 1u << 22;          // 4 MiB, the binder's page
constexpr uint32_t kPageDwords = kPageBytes / 4u;

struct Args {
    std::string dxil;
    std::string heap_out;
    std::string seed;
    uint32_t groups = 1;
    uint32_t desc_sgpr = 4;      // which user-data SGPR holds the descriptor VA
    uint64_t desc_va = 0x40000000ull;
    uint64_t dest_va = 0x50000000ull;
    uint32_t heap_bytes = 16u * 1024u * 1024u;
    bool warp = false;
};

uint64_t parse_hex(const char* text) {
    return std::strtoull(text, nullptr, 0);
}

bool read_file(const std::string& path, std::vector<uint8_t>& out) {
    FILE* file = std::fopen(path.c_str(), "rb");
    if (!file) return false;
    std::fseek(file, 0, SEEK_END);
    long size = std::ftell(file);
    std::fseek(file, 0, SEEK_SET);
    if (size < 0) { std::fclose(file); return false; }
    out.resize((size_t)size);
    size_t got = size ? std::fread(out.data(), 1, (size_t)size, file) : 0;
    std::fclose(file);
    return got == (size_t)size;
}

bool write_file(const std::string& path, const void* data, size_t size) {
    FILE* file = std::fopen(path.c_str(), "wb");
    if (!file) return false;
    size_t put = size ? std::fwrite(data, 1, size, file) : 0;
    std::fclose(file);
    return put == size;
}

// Minimal single-submission executor.
struct Exec {
    ID3D12Device* device = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    uint64_t value = 0;

    bool init(ID3D12Device* dev) {
        device = dev;
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        if (FAILED(device->CreateCommandQueue(&qd, IID_PPV_ARGS(&queue)))) return false;
        if (FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                  IID_PPV_ARGS(&allocator)))) return false;
        if (FAILED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator,
                                             nullptr, IID_PPV_ARGS(&list)))) return false;
        if (FAILED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence))))
            return false;
        event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
        return event != nullptr;
    }
    bool run() {
        if (FAILED(list->Close())) return false;
        ID3D12CommandList* lists[1] = {list};
        queue->ExecuteCommandLists(1, lists);
        value++;
        if (FAILED(queue->Signal(fence, value))) return false;
        if (fence->GetCompletedValue() < value) {
            if (FAILED(fence->SetEventOnCompletion(value, event))) return false;
            WaitForSingleObject(event, 30000);
        }
        return fence->GetCompletedValue() >= value;
    }
    ~Exec() {
        if (event) CloseHandle(event);
        if (fence) fence->Release();
        if (list) list->Release();
        if (allocator) allocator->Release();
        if (queue) queue->Release();
    }
};

ID3D12Device* create_device(bool warp) {
    // Explicit IIDs: MinGW's dxgi headers do not give these types a __uuidof.
    static const GUID kFactory4 =
        {0x1bc6ea02, 0xef36, 0x464f, {0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a}};
    static const GUID kAdapter =
        {0x2411e7e1, 0x12ac, 0x4ccf, {0xbd, 0x14, 0x97, 0x98, 0xe8, 0x53, 0x4d, 0xc0}};
    IDXGIFactory4* factory = nullptr;
    if (FAILED(CreateDXGIFactory1(kFactory4, (void**)&factory)) || !factory) return nullptr;
    IDXGIAdapter* adapter = nullptr;
    if (warp) {
        factory->EnumWarpAdapter(kAdapter, (void**)&adapter);
    } else {
        factory->EnumAdapters(0, &adapter);
    }
    factory->Release();
    if (!adapter) return nullptr;
    ID3D12Device* device = nullptr;
    HRESULT hr = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, __uuidof(ID3D12Device),
                                   (void**)&device);
    adapter->Release();
    return SUCCEEDED(hr) ? device : nullptr;
}

} // namespace

int main(int argc, char** argv) {
    Args args;
    for (int i = 1; i < argc; i++) {
        const char* a = argv[i];
        auto next = [&](const char* what) -> const char* {
            if (i + 1 >= argc) { std::fprintf(stderr, "%s needs a value\n", what); std::exit(2); }
            return argv[++i];
        };
        if (!std::strcmp(a, "--dxil")) args.dxil = next(a);
        else if (!std::strcmp(a, "--heap-out")) args.heap_out = next(a);
        else if (!std::strcmp(a, "--seed")) args.seed = next(a);
        else if (!std::strcmp(a, "--groups")) args.groups = (uint32_t)std::strtoul(next(a), nullptr, 0);
        else if (!std::strcmp(a, "--desc-sgpr")) args.desc_sgpr = (uint32_t)std::strtoul(next(a), nullptr, 0);
        else if (!std::strcmp(a, "--desc-va")) args.desc_va = parse_hex(next(a));
        else if (!std::strcmp(a, "--dest-va")) args.dest_va = parse_hex(next(a));
        else if (!std::strcmp(a, "--heap-bytes")) args.heap_bytes = (uint32_t)std::strtoul(next(a), nullptr, 0);
        else if (!std::strcmp(a, "--warp")) args.warp = true;
        else { std::fprintf(stderr, "unknown argument %s\n", a); return 2; }
    }
    if (args.dxil.empty() || args.heap_out.empty()) {
        std::fprintf(stderr, "usage: d3d12_logical --dxil <file> --heap-out <file> "
                             "[--seed <file>] [--groups N] [--desc-sgpr N] [--desc-va HEX] "
                             "[--dest-va HEX] [--heap-bytes N] [--warp]\n");
        return 2;
    }
    std::vector<uint8_t> dxil;
    if (!read_file(args.dxil, dxil)) { std::fprintf(stderr, "cannot read %s\n", args.dxil.c_str()); return 2; }

    ID3D12Device* device = create_device(args.warp);
    if (!device) { std::fprintf(stderr, "no D3D12 device\n"); return 3; }

    devicex_logical_desc desc = {};
    desc.struct_size = sizeof(desc);
    desc.version = DEVICEX_LOGICAL_DESC_VERSION;
    desc.va_heap_bytes = args.heap_bytes;
    devicex_logical_binder* binder = nullptr;
    HRESULT hr = devicex_logical_create(device, &desc, &binder);
    if (FAILED(hr) || !binder) {
        std::fprintf(stderr, "binder create HRESULT=0x%08lx\n", (unsigned long)hr);
        device->Release();
        return 4;
    }

    // Publish the descriptor page then the destination page.  The binder gives
    // them %va_heap slots 0 and 1 in that order.
    devicex_logical_va_range ranges[2] = {
        {args.desc_va & ~(uint64_t)(kPageBytes - 1), kPageBytes},
        {args.dest_va & ~(uint64_t)(kPageBytes - 1), kPageBytes},
    };
    if (devicex_logical_va_publish(binder, ranges, 2) != 2) {
        std::fprintf(stderr, "va_publish failed\n");
        devicex_logical_destroy(binder); device->Release(); return 4;
    }

    uint32_t* heap = (uint32_t*)devicex_logical_va_heap_ptr(binder);
    uint64_t heap_bytes = devicex_logical_va_heap_bytes(binder);
    std::memset(heap, 0, (size_t)heap_bytes);

    // The V# at the descriptor page (offset 0): dword0 = base low 32,
    // dword1 low 16 = base high, dword2 = record count, dword3 = flags.
    heap[0] = (uint32_t)(args.dest_va & 0xFFFFFFFFull);
    heap[1] = (uint32_t)((args.dest_va >> 32) & 0xFFFFull);
    heap[2] = 0x400u;      // 1024 dwords (the strict buffers are 0x1000 bytes)
    heap[3] = 0u;

    // Seed the destination page with the strict run's input, if given.
    if (!args.seed.empty()) {
        std::vector<uint8_t> seed;
        if (!read_file(args.seed, seed)) {
            std::fprintf(stderr, "cannot read seed %s\n", args.seed.c_str());
            devicex_logical_destroy(binder); device->Release(); return 2;
        }
        size_t room = (size_t)(kPageBytes - (args.dest_va & (kPageBytes - 1)));
        if (seed.size() > room) seed.resize(room);
        std::memcpy((uint8_t*)heap + (size_t)kPageDwords * 4u +
                        (args.dest_va & (kPageBytes - 1)),
                    seed.data(), seed.size());
    }
    if (FAILED(devicex_logical_va_heap_commit(binder))) {
        std::fprintf(stderr, "va_heap commit failed\n");
        devicex_logical_destroy(binder); device->Release(); return 4;
    }

    uint32_t user[DEVICEX_LOGICAL_USER_DWORDS] = {0};
    if (args.desc_sgpr >= DEVICEX_LOGICAL_USER_SGPRS) {
        std::fprintf(stderr, "--desc-sgpr %u is outside s0..s31\n", args.desc_sgpr);
        devicex_logical_destroy(binder); device->Release(); return 2;
    }
    user[args.desc_sgpr] = (uint32_t)(args.desc_va & 0xFFFFFFFFull);
    if (args.desc_sgpr + 1u < DEVICEX_LOGICAL_USER_SGPRS)
        user[args.desc_sgpr + 1u] = (uint32_t)((args.desc_va >> 32) & 0xFFFFFFFFull);
    if (FAILED(devicex_logical_user_data(binder, user, DEVICEX_LOGICAL_USER_DWORDS))) {
        std::fprintf(stderr, "user_data failed\n");
        devicex_logical_destroy(binder); device->Release(); return 4;
    }

    // PSO with the binder's unified root signature.
    void* root = devicex_logical_root_signature(binder);
    D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
    pd.pRootSignature = (ID3D12RootSignature*)root;
    pd.CS.pShaderBytecode = dxil.data();
    pd.CS.BytecodeLength = dxil.size();
    ID3D12PipelineState* pso = nullptr;
    hr = device->CreateComputePipelineState(&pd, IID_PPV_ARGS(&pso));
    if (FAILED(hr) || !pso) {
        std::fprintf(stderr, "CreateComputePipelineState HRESULT=0x%08lx\n", (unsigned long)hr);
        devicex_logical_destroy(binder); device->Release(); return 5;
    }

    Exec ex;
    int rc = 0;
    if (!ex.init(device)) { rc = 6; }
    else {
        ex.list->SetPipelineState(pso);
        hr = devicex_logical_bind(binder, ex.list, 0 /* compute */);
        if (FAILED(hr)) { std::fprintf(stderr, "bind HRESULT=0x%08lx\n", (unsigned long)hr); rc = 6; }
        else {
            ex.list->Dispatch(args.groups, 1, 1);
            if (!ex.run()) { std::fprintf(stderr, "dispatch did not complete\n"); rc = 6; }
            else if (FAILED(devicex_logical_va_heap_readback(binder))) {
                std::fprintf(stderr, "readback failed\n"); rc = 6;
            }
        }
    }
    if (rc == 0) {
        if (!write_file(args.heap_out, devicex_logical_va_heap_ptr(binder), (size_t)heap_bytes)) {
            std::fprintf(stderr, "cannot write %s\n", args.heap_out.c_str()); rc = 6;
        } else {
            devicex_logical_stats st = {};
            st.struct_size = sizeof(st);
            devicex_logical_get_stats(binder, &st);
            std::printf("{\"ok\":true,\"warp\":%s,\"va_heap_bytes\":%llu,"
                        "\"pages_published\":%u,\"desc_va\":\"0x%llX\",\"dest_va\":\"0x%llX\","
                        "\"groups\":%u}\n",
                        args.warp ? "true" : "false",
                        (unsigned long long)heap_bytes, st.pages_published,
                        (unsigned long long)args.desc_va, (unsigned long long)args.dest_va,
                        args.groups);
        }
    }
    pso->Release();
    devicex_logical_destroy(binder);
    device->Release();
    return rc;
}
