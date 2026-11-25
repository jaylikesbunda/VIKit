// xmem_gpu_test.cpp -- self-authored round-trip test for the GPU-visible
// XMem layer.  No package code is loaded or executed.
//
// For each shipped attribute word:
//   * allocate through gdkhost_xmem_alloc()
//   * XMemVirtualQuery it and check the truthful GPU-readable answer
//   * write a pattern through the CPU, flush, run a compute shader that
//     reads the buffer and writes a transformed copy, refresh, compare
//   * confirm the registry translates the CPU pointer to the same resource,
//     GPU VA and offset that XMemVirtualQuery reported
// Controls: foreign pointer, freed memory, misaligned request, exhausted
// budget, low-4-GiB request.

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>

#include <vector>
#include <string>

#include "gdkhost/gdkhost.h"

static int g_checks = 0;
static int g_failures = 0;
static bool g_warp = false;
static bool g_verbose = false;

static void check(bool condition, const char* what)
{
    ++g_checks;
    if (!condition) {
        ++g_failures;
        std::printf("FAIL  %s\n", what);
    } else if (g_verbose) {
        std::printf("ok    %s\n", what);
    }
}

template <typename T>
static void release(T*& p)
{
    if (p) { p->Release(); p = nullptr; }
}

static std::string exe_dir()
{
    char path[MAX_PATH] = {0};
    GetModuleFileNameA(nullptr, path, MAX_PATH);
    char* slash = strrchr(path, '\\');
    if (slash) *slash = '\0';
    return std::string(path);
}

static std::vector<unsigned char> read_file(const std::string& path)
{
    std::vector<unsigned char> data;
    FILE* f = fopen(path.c_str(), "rb");
    if (!f) return data;
    fseek(f, 0, SEEK_END);
    long n = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (n > 0) {
        data.resize((size_t)n);
        if (fread(data.data(), 1, (size_t)n, f) != (size_t)n) data.clear();
    }
    fclose(f);
    return data;
}

struct gpu_context {
    ID3D12Device* device = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12RootSignature* root = nullptr;
    ID3D12PipelineState* pso = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE fence_event = nullptr;
    UINT64 fence_value = 0;
};

static bool wait_queue(gpu_context& c)
{
    if (!c.queue || !c.fence || !c.fence_event) return false;
    c.fence_value += 1;
    if (FAILED(c.queue->Signal(c.fence, c.fence_value))) return false;
    if (c.fence->GetCompletedValue() < c.fence_value) {
        if (FAILED(c.fence->SetEventOnCompletion(c.fence_value,
                                                 c.fence_event))) return false;
        if (WaitForSingleObject(c.fence_event, 30000) != WAIT_OBJECT_0)
            return false;
    }
    return true;
}

static bool create_device(gpu_context& c)
{
    HRESULT hr;
    IDXGIFactory4* factory = nullptr;
    IDXGIAdapter* adapter = nullptr;

    if (g_warp) {
        hr = CreateDXGIFactory1(__uuidof(IDXGIFactory4), (void**)&factory);
        if (FAILED(hr)) { std::printf("CreateDXGIFactory1 hr=0x%08lX\n",
                                      (unsigned long)hr); return false; }
        hr = factory->EnumWarpAdapter(__uuidof(IDXGIAdapter), (void**)&adapter);
        if (FAILED(hr)) { release(factory); return false; }
    }
    hr = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0,
                           __uuidof(ID3D12Device), (void**)&c.device);
    release(adapter);
    release(factory);
    if (FAILED(hr)) {
        std::printf("D3D12CreateDevice hr=0x%08lX\n", (unsigned long)hr);
        return false;
    }

    D3D12_COMMAND_QUEUE_DESC qd = {};
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    hr = c.device->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue),
                                      (void**)&c.queue);
    if (FAILED(hr)) return false;
    hr = c.device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                          __uuidof(ID3D12CommandAllocator),
                                          (void**)&c.allocator);
    if (FAILED(hr)) return false;
    hr = c.device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT,
                                     c.allocator, nullptr,
                                     __uuidof(ID3D12GraphicsCommandList),
                                     (void**)&c.list);
    if (FAILED(hr)) return false;
    c.list->Close();
    hr = c.device->CreateFence(0, D3D12_FENCE_FLAG_NONE,
                               __uuidof(ID3D12Fence), (void**)&c.fence);
    if (FAILED(hr)) return false;
    c.fence_event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
    return c.fence_event != nullptr;
}

static bool create_pipeline(gpu_context& c, const std::string& cso_path)
{
    std::vector<unsigned char> cso = read_file(cso_path);
    if (cso.size() < 4 || cso[0] != 'D' || cso[1] != 'X' || cso[2] != 'B' ||
        cso[3] != 'C') {
        std::printf("shader blob missing/not DXBC: %s (%zu bytes)\n",
                    cso_path.c_str(), cso.size());
        return false;
    }

    D3D12_ROOT_PARAMETER params[2] = {};
    for (UINT i = 0; i < 2; ++i) {
        params[i].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        params[i].Descriptor.ShaderRegister = i;
        params[i].Descriptor.RegisterSpace = 0;
        params[i].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    }
    D3D12_ROOT_SIGNATURE_DESC rs = {};
    rs.NumParameters = 2;
    rs.pParameters = params;
    rs.NumStaticSamplers = 0;
    rs.pStaticSamplers = nullptr;
    rs.Flags = D3D12_ROOT_SIGNATURE_FLAG_NONE;

    D3D12_VERSIONED_ROOT_SIGNATURE_DESC vrs = {};
    vrs.Version = D3D_ROOT_SIGNATURE_VERSION_1_0;
    vrs.Desc_1_0 = rs;

    ID3DBlob* blob = nullptr;
    ID3DBlob* error = nullptr;
    HRESULT hr = D3D12SerializeVersionedRootSignature(&vrs, &blob, &error);
    if (FAILED(hr)) {
        std::printf("D3D12SerializeVersionedRootSignature hr=0x%08lX\n",
                    (unsigned long)hr);
        if (error) std::printf("%s\n", (const char*)error->GetBufferPointer());
        release(error);
        return false;
    }
    hr = c.device->CreateRootSignature(0, blob->GetBufferPointer(),
                                       blob->GetBufferSize(),
                                       __uuidof(ID3D12RootSignature),
                                       (void**)&c.root);
    release(blob);
    release(error);
    if (FAILED(hr)) return false;

    D3D12_COMPUTE_PIPELINE_STATE_DESC pso = {};
    pso.pRootSignature = c.root;
    pso.CS.pShaderBytecode = cso.data();
    pso.CS.BytecodeLength = cso.size();
    hr = c.device->CreateComputePipelineState(&pso,
                                              __uuidof(ID3D12PipelineState),
                                              (void**)&c.pso);
    if (FAILED(hr)) {
        std::printf("CreateComputePipelineState hr=0x%08lX\n",
                    (unsigned long)hr);
        return false;
    }
    return true;
}

static bool dispatch_transform(gpu_context& c, void* src, void* dst,
                               uint32_t bytes)
{
    void* src_res = nullptr;
    void* dst_res = nullptr;
    uint64_t src_va = 0;
    uint64_t dst_va = 0;
    uint64_t off = 0;

    if (gdkhost_xmem_gpu_resolve(src, &src_res, &src_va, &off) != GDKHOST_S_OK)
        return false;
    if (gdkhost_xmem_gpu_resolve(dst, &dst_res, &dst_va, &off) != GDKHOST_S_OK)
        return false;

    c.allocator->Reset();
    c.list->Reset(c.allocator, nullptr);

    D3D12_RESOURCE_BARRIER barriers[2] = {};
    barriers[0].Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barriers[0].Transition.pResource = (ID3D12Resource*)src_res;
    barriers[0].Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    barriers[0].Transition.StateBefore = D3D12_RESOURCE_STATE_COMMON;
    barriers[0].Transition.StateAfter = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    barriers[1] = barriers[0];
    barriers[1].Transition.pResource = (ID3D12Resource*)dst_res;
    c.list->ResourceBarrier(2, barriers);

    c.list->SetPipelineState(c.pso);
    c.list->SetComputeRootSignature(c.root);
    c.list->SetComputeRootUnorderedAccessView(0, src_va);
    c.list->SetComputeRootUnorderedAccessView(1, dst_va);
    c.list->Dispatch(bytes / 4u / 64u, 1, 1);

    D3D12_RESOURCE_BARRIER uav = {};
    uav.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
    uav.UAV.pResource = (ID3D12Resource*)dst_res;
    c.list->ResourceBarrier(1, &uav);

    barriers[0].Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    barriers[0].Transition.StateAfter = D3D12_RESOURCE_STATE_COMMON;
    barriers[1] = barriers[0];
    c.list->ResourceBarrier(2, barriers);

    c.list->Close();
    ID3D12CommandList* lists[1] = { c.list };
    c.queue->ExecuteCommandLists(1, lists);
    if (!wait_queue(c)) return false;

    gdkhost_xmem_gpu_set_state(src, D3D12_RESOURCE_STATE_COMMON);
    gdkhost_xmem_gpu_set_state(dst, D3D12_RESOURCE_STATE_COMMON);
    return true;
}

static void close_device(gpu_context& c)
{
    if (c.fence_event) CloseHandle(c.fence_event);
    release(c.fence);
    release(c.pso);
    release(c.root);
    release(c.list);
    release(c.allocator);
    release(c.queue);
    release(c.device);
}

static bool check_registry(const void* ptr, uint32_t expect_memtype,
                           uint32_t expect_allocator, bool expect_gpu)
{
    gdkhost_xmem_basic_information info = {};
    info.struct_size = sizeof info;
    if (gdkhost_xmem_virtual_query_ex(nullptr, ptr, &info, sizeof info) != GDKHOST_TRUE)
        return false;
    if (!expect_gpu) {
        return info.gpu_access == 0 && info.is_gpu_visible == 0;
    }
    if (info.gpu_access != GDKHOST_XMEM_GPU_ACCESS_BOTH ||
        info.is_gpu_visible != 1 || info.gpu_va == 0 ||
        info.gpu_resource == nullptr)
        return false;
    if (info.memory_type != expect_memtype ||
        info.allocator_id != expect_allocator)
        return false;
    {
        void* res = nullptr;
        uint64_t va = 0;
        uint64_t off = 0;
        if (gdkhost_xmem_gpu_resolve(ptr, &res, &va, &off) != GDKHOST_S_OK)
            return false;
        if (res != info.gpu_resource || va != info.gpu_va)
            return false;
        ID3D12Resource* r = (ID3D12Resource*)res;
        if (r->GetGPUVirtualAddress() + off != va) return false;
    }
    return true;
}

static void test_word(gpu_context& c, const char* name, uint64_t word,
                      bool gpu_visible, uint32_t memtype, uint32_t allocator,
                      uint32_t bytes)
{
    std::printf("\n[%s] word 0x%016llX\n", name, (unsigned long long)word);
    gdkhost_xmem_stats before = {};
    gdkhost_xmem_working_set_statistics ws_before = {};
    gdkhost_xmem_stats after = {};
    gdkhost_xmem_working_set_statistics ws_after = {};
    before.struct_size = sizeof before;
    ws_before.struct_size = sizeof ws_before;
    gdkhost_xmem_get_stats(&before);
    // The v2 GPU fields live past the 0x80-byte console prefix, so the
    // bounded host form is required to receive them.
    gdkhost_xmem_get_working_set_statistics_ex(
        GDKHOST_XMEM_WORKING_SET_ALL, &ws_before, sizeof ws_before);

    void* p = gdkhost_xmem_alloc(bytes, word);
    check(p != nullptr, "allocate with the shipped word");
    if (!p) return;

    check(check_registry(p, memtype, allocator, gpu_visible),
          gpu_visible ? "query says GPU-readable and resolves to the resource"
                      : "query says not GPU-readable");
    if (gpu_visible) {
        gdkhost_xmem_gpu_info gi = {};
        gi.struct_size = sizeof gi;
        if (gdkhost_xmem_gpu_get_info(p, &gi) == GDKHOST_S_OK) {
            std::printf("      backend: %s, GPU VA 0x%llX, %llu bytes\n",
                        gi.backend == GDKHOST_XMEM_GPU_BACKEND_CPU_VISIBLE
                            ? "CPU-visible custom heap"
                            : "default heap + CPU mirror",
                        (unsigned long long)gi.gpu_va,
                        (unsigned long long)gi.size);
        }
    }
    check(gdkhost_xmem_gpu_set_state(p, D3D12_RESOURCE_STATE_COMMON) ==
              (gpu_visible ? GDKHOST_S_OK : GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE),
          "GPU state API distinguishes the backing kind");

    after.struct_size = sizeof after;
    ws_after.struct_size = sizeof ws_after;
    gdkhost_xmem_get_stats(&after);
    gdkhost_xmem_get_working_set_statistics_ex(
        GDKHOST_XMEM_WORKING_SET_ALL, &ws_after, sizeof ws_after);
    check(after.live_bytes >= before.live_bytes + bytes,
          "arena live bytes grow by the allocation");
    check(after.gpu_live_bytes >= before.gpu_live_bytes +
              (gpu_visible ? bytes : 0),
          "GPU live counter grows for a GPU word only");
    check(ws_after.title_working_set >= ws_before.title_working_set + bytes,
          "working-set title partition shows the allocation delta");
    if (gpu_visible) {
        check(ws_after.working_set_size >= ws_before.working_set_size + bytes,
              "working-set run-time field shows the GPU allocation delta");
    }
    check(ws_after.title_gpu_bytes >= ws_before.title_gpu_bytes +
              (gpu_visible ? bytes : 0),
          "working-set GPU partition shows the delta");

    memset(p, 0x11, bytes);

    if (gpu_visible) {
        void* q = gdkhost_xmem_alloc(bytes, word);
        check(q != nullptr, "second GPU allocation");
        if (q) {
            std::vector<uint32_t> cpu((size_t)bytes / 4);
            std::vector<uint32_t> got((size_t)bytes / 4);
            for (size_t i = 0; i < cpu.size(); ++i)
                cpu[i] = (uint32_t)(i * 2654435761u + 0x12345678u);
            memcpy(p, cpu.data(), bytes);
            memset(q, 0, bytes);

            check(gdkhost_xmem_gpu_flush(p, bytes) == GDKHOST_S_OK,
                  "flush CPU writes of the source");
            check(gdkhost_xmem_gpu_flush(q, bytes) == GDKHOST_S_OK,
                  "flush CPU writes of the destination");

            check(dispatch_transform(c, p, q, bytes),
                  "compute shader dispatch on the GPU resources");

            check(gdkhost_xmem_gpu_refresh(q, bytes) == GDKHOST_S_OK,
                  "refresh GPU writes into the CPU mirror");
            memcpy(got.data(), q, bytes);
            bool same = true;
            for (size_t i = 0; i < cpu.size(); ++i) {
                uint32_t want = (cpu[i] * 3u) ^ 0x5A5A5A5Au;
                if (got[i] != want) { same = false; break; }
            }
            check(same, "CPU write -> GPU read -> CPU read matches");

            // Direction two: GPU writes a fresh buffer, CPU reads it.
            check(dispatch_transform(c, q, p, bytes),
                  "second dispatch writes back into the first buffer");
            check(gdkhost_xmem_gpu_refresh(p, bytes) == GDKHOST_S_OK,
                  "refresh the GPU-written buffer");
            memcpy(got.data(), p, bytes);
            same = true;
            for (size_t i = 0; i < cpu.size(); ++i) {
                uint32_t first = (cpu[i] * 3u) ^ 0x5A5A5A5Au;
                uint32_t want = (first * 3u) ^ 0x5A5A5A5Au;
                if (got[i] != want) { same = false; break; }
            }
            check(same, "GPU write -> CPU read matches");

            gdkhost_xmem_free(q, word);
        }
    }

    // A freed GPU block must be rejected, not reported as usable.
    gdkhost_xmem_free(p, word);
    {
        gdkhost_xmem_basic_information info = {};
        info.struct_size = sizeof info;
        check(gdkhost_xmem_virtual_query_ex(nullptr, p, &info, sizeof info) == GDKHOST_FALSE,
              "query rejects the freed allocation");
        check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_FREED,
              "freed reason is recorded");
    }
}

static void test_staging_backend(gpu_context& c)
{
    std::printf("\n[staging backend] default heap + CPU mirror\n");
    const uint32_t bytes = 65536;
    void* src = gdkhost_xmem_alloc_ex(
        bytes, 0, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
        GDKHOST_XMEM_ALLOC_FORCE_STAGING | GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
    void* dst = gdkhost_xmem_alloc_ex(
        bytes, 0, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
        GDKHOST_XMEM_ALLOC_FORCE_STAGING | GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
    check(src != nullptr && dst != nullptr, "two staging-backed allocations");
    if (!src || !dst) {
        if (src) gdkhost_xmem_free(src, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
        if (dst) gdkhost_xmem_free(dst, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
        return;
    }
    {
        gdkhost_xmem_gpu_info gi = {};
        gi.struct_size = sizeof gi;
        check(gdkhost_xmem_gpu_get_info(src, &gi) == GDKHOST_S_OK &&
              gi.backend == GDKHOST_XMEM_GPU_BACKEND_STAGING,
              "backend is the upload/readback mirror");
    }

    std::vector<uint32_t> cpu(bytes / 4);
    std::vector<uint32_t> got(bytes / 4);
    for (size_t i = 0; i < cpu.size(); ++i)
        cpu[i] = (uint32_t)(i * 2246822519u + 0xABCDEF01u);
    memcpy(src, cpu.data(), bytes);
    memset(dst, 0, bytes);
    check(gdkhost_xmem_gpu_flush(src, bytes) == GDKHOST_S_OK,
          "staging flush source");
    check(gdkhost_xmem_gpu_flush(dst, bytes) == GDKHOST_S_OK,
          "staging flush destination");
    check(dispatch_transform(c, src, dst, bytes),
          "compute dispatch on staging-backed resources");
    check(gdkhost_xmem_gpu_refresh(dst, bytes) == GDKHOST_S_OK,
          "staging refresh into the CPU mirror");
    memcpy(got.data(), dst, bytes);
    bool same = true;
    for (size_t i = 0; i < cpu.size(); ++i) {
        if (got[i] != ((cpu[i] * 3u) ^ 0x5A5A5A5Au)) { same = false; break; }
    }
    check(same, "staging CPU -> GPU -> CPU round-trip matches");
    gdkhost_xmem_free(src, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
    gdkhost_xmem_free(dst, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
}

int main(int argc, char** argv)
{
    for (int i = 1; i < argc; ++i) {
        if (strcmp(argv[i], "--warp") == 0) g_warp = true;
        else if (strcmp(argv[i], "--verbose") == 0) g_verbose = true;
        else if (strcmp(argv[i], "--help") == 0) {
            std::printf("usage: xmem_gpu_test [--warp] [--verbose]\n");
            return 0;
        }
    }

    std::printf("gdk-host %s GPU round-trip test (%s)\n", gdkhost_version(),
                g_warp ? "WARP" : "hardware");

    gpu_context c;
    if (!create_device(c)) {
        std::printf("RESULT: SKIP (no D3D12 device)\n");
        return 2;
    }
    check(gdkhost_xmem_gpu_init(c.device) == GDKHOST_S_OK,
          "install the caller's D3D12 device in the XMem layer");

    gdkhost_xmem_gpu_device di = {};
    di.struct_size = sizeof di;
    check(gdkhost_xmem_gpu_device_info(&di) == GDKHOST_S_OK,
          "GPU device info");
    std::printf("      device: %s\n", di.description);
    std::printf("      GPU VA bits: resource=%u process=%u UMA=%u\n",
                di.max_gpu_va_bits_per_resource,
                di.max_gpu_va_bits_per_process, di.is_uma);

    std::string cso = exe_dir() + "\\xmem_gpu_test.cso";
    if (!create_pipeline(c, cso)) {
        std::printf("RESULT: FAIL (pipeline)\n");
        close_device(c);
        return 1;
    }

    test_word(c, "FSR4 ACO staging", GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
              true, GDKHOST_XALLOC_MEMTYPE_GRAPHICS_5, 0, 65536);
    test_word(c, "Bink RAD heap", GDKHOST_XMEM_ATTRIBUTE_BINK_RAD_HEAP,
              false, GDKHOST_XALLOC_MEMTYPE_HEAP, 0xE5, 65536);
    test_word(c, "host default", GDKHOST_XMEM_ATTRIBUTE_DEFAULT,
              false, GDKHOST_XALLOC_MEMTYPE_HEAP, 0, 65536);
    test_staging_backend(c);

    std::printf("\n[controls]\n");

    // A non-XMem pointer is committed but not GPU-readable.
    {
        int local = 0;
        gdkhost_xmem_basic_information info = {};
        info.struct_size = sizeof info;
        check(gdkhost_xmem_virtual_query_ex(nullptr, &local, &info, sizeof info) ==
                  GDKHOST_TRUE,
              "query a foreign pointer");
        check(info.gpu_access == 0 && info.is_gpu_visible == 0 &&
              info.is_owned == 0,
              "foreign pointer reports not GPU-readable");
        check(gdkhost_xmem_gpu_get_info(&local, nullptr) ==
                  GDKHOST_E_POINTER,
              "GPU lookup rejects a NULL output");
    }

    // Misaligned request: explicit non-power-of-two alignment.
    {
        void* p = gdkhost_xmem_alloc_aligned(
            4096, 3000, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
        check(p == nullptr, "misaligned explicit request fails");
        check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_INVALID_ALIGN,
              "misaligned request reports the documented error");
    }

    // Exhausted budget fails cleanly.
    {
        uint64_t used = 0, limit = 0;
        gdkhost_xmem_gpu_get_budget(&used, &limit);
        gdkhost_xmem_gpu_set_budget(used + 4096);
        void* p = gdkhost_xmem_alloc_ex(
            8192, 0, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
            GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
        check(p == nullptr, "allocation beyond the GPU budget fails");
        check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_BUDGET,
              "budget exhaustion reports the budget error");
        gdkhost_xmem_gpu_set_budget(limit);
        void* q = gdkhost_xmem_alloc(4096,
                                     GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
        check(q != nullptr, "allocation succeeds again after lifting the budget");
        if (q) gdkhost_xmem_free(q, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
    }

    // Low-4-GiB placement: Windows cannot guarantee it.  Either the driver
    // placed the VA below 4 GiB, or the layer fails honestly.
    {
        void* p = gdkhost_xmem_alloc_ex(
            65536, 0, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
            GDKHOST_XMEM_ALLOC_LOW4G | GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
        if (p) {
            gdkhost_xmem_gpu_info gi = {};
            gi.struct_size = sizeof gi;
            check(gdkhost_xmem_gpu_get_info(p, &gi) == GDKHOST_S_OK,
                  "low-4G allocation is registered");
            check(gi.low4g_ok == 1 && gi.gpu_va + gi.size <= 0x100000000ull,
                  "low-4G GPU VA is actually below 4 GiB");
            std::printf("      low-4G placement succeeded at GPU VA 0x%llX\n",
                        (unsigned long long)gi.gpu_va);
            gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
        } else {
            check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_NO_LOW4G,
                  "low-4G request fails with the documented error");
        }
    }

    // Working-set delta returns to baseline after all allocations are freed.
    {
        gdkhost_xmem_stats s = {};
        s.struct_size = sizeof s;
        gdkhost_xmem_get_stats(&s);
        check(s.live_blocks == 0 && s.gpu_live_bytes == 0,
              "all allocations released");
    }

    close_device(c);
    gdkhost_xmem_gpu_shutdown();

    std::printf("\n--- summary ---\n");
    std::printf("checks: %d  failures: %d\n", g_checks, g_failures);
    if (g_failures) {
        std::printf("RESULT: FAIL\n");
        return 1;
    }
    std::printf("RESULT: PASS\n");
    return 0;
}
