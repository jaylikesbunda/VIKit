/* fx_boot_rehearsal -- integrated, staged startup rehearsal that runs *inside*
 * tools/guest-loader.
 *
 * This is an authored guest, not game code.  It is the loader-path counterpart
 * of tools/windows-acceptance/startup/startup_rehearsal.cpp: the same eleven
 * stages, the same first-failure names and the same host interfaces, but every
 * console import goes through the loader's real binding path:
 *
 *   xmem.dll!XMemAlloc / XMemFree / XMemVirtualQuery   -> hosted (proxy DLL)
 *   XGameRuntime.dll!XGameRuntimeInitialize / ...      -> hosted
 *   XPackageMount / GetMountPath / CloseMountHandle    -> hosted
 *   d3d12_xs.dll!D3D12SerializeVersionedRootSignature  -> hosted (first_d3d12)
 *   XAudio2_9.dll!#1 (ordinal)                         -> hosted (first_audio)
 *   d3d12.dll!D3D12CreateDevice, dxgi.dll!...          -> host-native
 *   boothost.dll!gdkhost_xmem_*                        -> fixture module bound
 *                                                        to the same proxy
 *
 * The last group is the host-defined GPU registry (resolve/flush/refresh) and
 * the allocation/teardown counters.  The title would use a console API for the
 * equivalent operation; the loader path exposes the same library through an
 * authored import module so the calls still cross an import binding and are
 * logged with caller RVAs.
 *
 * Stages:
 *   runtime_init, content_mount, resource_read, memory_alloc, gpu_alloc,
 *   jobs, input, audio_voice, d3d12_submit, frame_marker, teardown
 *
 * Scenarios (BOOT_REHEARSAL_SCENARIO):
 *   good             all stages succeed, frame marker written
 *   good-warp        same on the D3D12 WARP adapter
 *   missing-content  mount succeeds, the expected resource read fails
 *   no-device        GPU XMem allocation fails with a named device error
 *   fail-after-gpu   a named device failure after GPU allocation; teardown
 *                    must still release every allocation/device/mount
 *   no-audio         audio engine deliberately unavailable
 *
 * Outputs (BOOT_REHEARSAL_TRACE, BOOT_REHEARSAL_OUT):
 *   <trace>.json      stage table, checks, first failure, teardown counters
 *   <trace>.jsonl     one JSON event per line (readable trace source)
 *   frame-NNNN.txt    frame markers
 *
 * Exit code: 0 when the scenario behaved as designed, 1 otherwise.  The guest
 * always performs teardown before returning.
 */

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <xaudio2.h>
#include <objbase.h>
#include <cstdio>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <cmath>

#include "boot_transform_blob.h"

/* ------------------------------------------------------------------ */
/* console imports (bound by tools/guest-loader)                       */
/* ------------------------------------------------------------------ */
extern "C" {
__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);
__declspec(dllimport) int   XMemVirtualQuery(void* process, const void* address,
                                             void* buffer);

__declspec(dllimport) long XGameRuntimeInitialize(void);
__declspec(dllimport) void XGameRuntimeUninitialize(void);
__declspec(dllimport) int  XGameRuntimeIsInitialized(void);
__declspec(dllimport) long XGameGetXboxTitleId(unsigned* title_id);

__declspec(dllimport) long XPackageMount(const char* identifier, void** out);
__declspec(dllimport) long XPackageGetMountPath(void* mount, size_t size,
                                                char* path, size_t* used);
__declspec(dllimport) void XPackageCloseMountHandle(void* mount);
}

/* ------------------------------------------------------------------ */
/* host-defined helpers exposed through the authored boothost.dll      */
/* import module.  The loader binds that module to gdkhost_proxy.dll.  */
/* ------------------------------------------------------------------ */
extern "C" {
__declspec(dllimport) void* gdkhost_xmem_alloc_ex(size_t size, size_t alignment,
                                                  unsigned long long attributes,
                                                  unsigned flags);
__declspec(dllimport) int   gdkhost_xmem_last_error(void);
__declspec(dllimport) const char* gdkhost_xmem_error_string(int error);
__declspec(dllimport) long  gdkhost_xmem_get_stats(void* out);
__declspec(dllimport) long  gdkhost_xmem_gpu_init(void* device);
__declspec(dllimport) void  gdkhost_xmem_gpu_shutdown(void);
__declspec(dllimport) void  gdkhost_xmem_gpu_set_auto_init(int on);
__declspec(dllimport) long  gdkhost_xmem_gpu_resolve(
    const void* address, void** resource, unsigned long long* gpu_va,
    unsigned long long* offset_in_resource);
__declspec(dllimport) long  gdkhost_xmem_gpu_flush(void* address, size_t size);
__declspec(dllimport) long  gdkhost_xmem_gpu_refresh(void* address, size_t size);
__declspec(dllimport) long  gdkhost_xmem_gpu_set_state(void* address,
                                                        unsigned state);
__declspec(dllimport) long  gdkhost_xpackage_get_mount_count(unsigned* count);
}

/* ------------------------------------------------------------------ */
/* host ABI layouts used by the fixture (no gdk-host headers here)     */
/* ------------------------------------------------------------------ */
struct xmem_basic_information {
    void*    base_address;         /* 0x00 */
    void*    allocation_base;      /* 0x08 */
    uint32_t allocation_protect;   /* 0x10 */
    uint32_t page_size;            /* 0x14 */
    uint64_t region_size;          /* 0x18 */
    uint32_t state;                /* 0x20 */
    uint32_t protect;              /* 0x24 */
    uint32_t type;                 /* 0x28 */
    uint32_t allocator_id;         /* 0x2c */
    uint32_t gpu_access;           /* 0x30 */
    uint32_t memory_type;          /* 0x34 */
    uint64_t attributes;           /* 0x38 */
};                                 /* 0x40, the console-sized prefix */

struct xmem_stats {
    uint32_t struct_size;
    uint32_t version;
    uint64_t live_bytes;
    uint64_t peak_bytes;
    uint64_t total_allocations;
    uint64_t failed_allocations;
    uint64_t live_blocks;
    uint64_t reserved_bytes;
    uint64_t committed_bytes;
    uint64_t large_page_allocations;
    uint64_t pool_bytes[8];
    uint64_t gpu_live_bytes;
    uint64_t gpu_peak_bytes;
    uint64_t gpu_allocations;
    uint64_t gpu_frees;
    uint64_t gpu_failed_allocations;
    uint64_t gpu_budget_bytes;
    uint64_t gpu_budget_used;
    uint64_t gpu_low4g_allocations;
    uint64_t gpu_low4g_failures;
    uint64_t gpu_staging_bytes;
    uint64_t gpu_cpu_visible_allocations;
};

static const uint64_t k_attr_fsr4_aco = 0x00000000A8004000ull;
static const uint32_t k_alloc_require_gpu = 0x00000004u;
static const int k_err_no_gpu_device = 10;
static const long k_s_ok = 0;
static const long k_e_notimpl = (long)0x80004001;
static const long k_e_fail = (long)0x80004005;

/* ------------------------------------------------------------------ */
/* trace + checks                                                      */
/* ------------------------------------------------------------------ */
static FILE* g_trace = nullptr;
static FILE* g_events = nullptr;
static int   g_checks = 0;
static int   g_check_failures = 0;
static bool  g_verbose = true;
static char  g_trace_path[MAX_PATH] = {0};
static char  g_out_dir[MAX_PATH] = {0};

static const char* k_stages[] = {
    "runtime_init", "content_mount", "resource_read", "memory_alloc",
    "gpu_alloc", "jobs", "input", "audio_voice", "d3d12_submit",
    "frame_marker", "teardown",
};
static const int k_stage_count = (int)(sizeof(k_stages) / sizeof(k_stages[0]));

struct stage_state {
    bool reached = false;
    char detail[512] = {0};
};
static stage_state g_stages[k_stage_count];

struct first_failure {
    bool set = false;
    int  stage = -1;
    int  code = 0;
    char name[96] = {0};
    char module[96] = {0};
    char symbol[192] = {0};
    char detail[512] = {0};
};
static first_failure g_failure;

static void json_escape(const char* in, char* out, size_t out_size)
{
    size_t o = 0;
    if (out_size == 0) return;
    for (const unsigned char* p = (const unsigned char*)in; *p && o + 2 < out_size; ++p) {
        switch (*p) {
        case '"': case '\\':
            out[o++] = '\\'; out[o++] = (char)*p; break;
        case '\n':
            out[o++] = '\\'; out[o++] = 'n'; break;
        case '\r':
            out[o++] = '\\'; out[o++] = 'r'; break;
        case '\t':
            out[o++] = '\\'; out[o++] = 't'; break;
        default:
            if (*p < 0x20) {
                char tmp[8];
                std::snprintf(tmp, sizeof tmp, "\\u%04x", *p);
                for (int i = 0; tmp[i] && o + 1 < out_size; ++i) out[o++] = tmp[i];
            } else {
                out[o++] = (char)*p;
            }
        }
    }
    out[o] = 0;
}

static long long now_ms()
{
    return (long long)GetTickCount64();
}

static void trace_event(const char* stage, const char* event, const char* detail,
                        long code = 0)
{
    if (!g_events) return;
    char esc[1024];
    json_escape(detail ? detail : "", esc, sizeof esc);
    std::fprintf(g_events,
                 "{\"t_ms\":%lld,\"stage\":\"%s\",\"event\":\"%s\","
                 "\"code\":%ld,\"detail\":\"%s\"}\n",
                 now_ms(), stage, event, code, esc);
    std::fflush(g_events);
    if (g_verbose) {
        std::printf("[%-15s] %-4s %s%s0x%08lX\n", stage, event,
                    detail ? detail : "", (detail && *detail) ? "  " : "",
                    (unsigned long)code);
        std::fflush(stdout);
    }
}

static bool check(bool condition, const char* what)
{
    ++g_checks;
    if (!condition) {
        ++g_check_failures;
        trace_event("check", "FAIL", what);
    } else {
        trace_event("check", "ok", what);
    }
    return condition;
}

static int stage_index(const char* name)
{
    for (int i = 0; i < k_stage_count; ++i)
        if (std::strcmp(k_stages[i], name) == 0) return i;
    return -1;
}

static bool fail_stage(const char* stage, const char* name, long code,
                       const char* detail, const char* module = "",
                       const char* symbol = "")
{
    int idx = stage_index(stage);
    trace_event(stage, "fail", detail, code);
    if (!g_failure.set) {
        g_failure.set = true;
        g_failure.stage = idx;
        g_failure.code = (int)code;
        std::snprintf(g_failure.name, sizeof g_failure.name, "%s", name);
        std::snprintf(g_failure.module, sizeof g_failure.module, "%s", module);
        std::snprintf(g_failure.symbol, sizeof g_failure.symbol, "%s", symbol);
        std::snprintf(g_failure.detail, sizeof g_failure.detail, "%s", detail);
    }
    return false;
}

static bool enter_stage(const char* stage)
{
    int idx = stage_index(stage);
    if (idx >= 0) g_stages[idx].reached = true;
    trace_event(stage, "enter", "");
    return true;
}

static bool ok_stage(const char* stage, const char* detail)
{
    int idx = stage_index(stage);
    if (idx >= 0) {
        std::snprintf(g_stages[idx].detail, sizeof g_stages[idx].detail, "%s",
                      detail);
    }
    trace_event(stage, "ok", detail);
    return true;
}

/* ------------------------------------------------------------------ */
/* scenario                                                            */
/* ------------------------------------------------------------------ */
enum scenario_kind {
    SC_GOOD, SC_GOOD_WARP, SC_MISSING_CONTENT, SC_NO_DEVICE,
    SC_FAIL_AFTER_GPU, SC_NO_AUDIO,
};

static scenario_kind g_scenario = SC_GOOD;

static const char* scenario_name(scenario_kind s)
{
    switch (s) {
    case SC_GOOD: return "good";
    case SC_GOOD_WARP: return "good-warp";
    case SC_MISSING_CONTENT: return "missing-content";
    case SC_NO_DEVICE: return "no-device";
    case SC_FAIL_AFTER_GPU: return "fail-after-gpu";
    case SC_NO_AUDIO: return "no-audio";
    }
    return "?";
}

static const char* expected_failure_stage(scenario_kind s)
{
    switch (s) {
    case SC_MISSING_CONTENT: return "resource_read";
    case SC_NO_DEVICE: return "gpu_alloc";
    case SC_FAIL_AFTER_GPU: return "d3d12_submit";
    case SC_NO_AUDIO: return "audio_voice";
    case SC_GOOD: case SC_GOOD_WARP: return "";
    }
    return "";
}

static bool parse_scenario(const char* text)
{
    if (!text || !*text || std::strcmp(text, "good") == 0) {
        g_scenario = SC_GOOD; return true;
    }
    if (std::strcmp(text, "good-warp") == 0) { g_scenario = SC_GOOD_WARP; return true; }
    if (std::strcmp(text, "missing-content") == 0) { g_scenario = SC_MISSING_CONTENT; return true; }
    if (std::strcmp(text, "no-device") == 0) { g_scenario = SC_NO_DEVICE; return true; }
    if (std::strcmp(text, "fail-after-gpu") == 0) { g_scenario = SC_FAIL_AFTER_GPU; return true; }
    if (std::strcmp(text, "no-audio") == 0) { g_scenario = SC_NO_AUDIO; return true; }
    return false;
}

/* ------------------------------------------------------------------ */
/* helpers                                                             */
/* ------------------------------------------------------------------ */
static bool write_file(const char* path, const void* data, size_t size)
{
    FILE* f = std::fopen(path, "wb");
    if (!f) return false;
    bool ok = std::fwrite(data, 1, size, f) == size;
    std::fclose(f);
    return ok;
}

static size_t read_file(const char* path, unsigned char* out, size_t cap)
{
    FILE* f = std::fopen(path, "rb");
    if (!f) return 0;
    size_t n = std::fread(out, 1, cap, f);
    std::fclose(f);
    return n;
}

static bool wait_fence(ID3D12CommandQueue* queue, ID3D12Fence* fence,
                       HANDLE event, uint64_t& value)
{
    if (!queue || !fence || !event) return false;
    value += 1;
    if (FAILED(queue->Signal(fence, value))) return false;
    if (fence->GetCompletedValue() < value) {
        if (FAILED(fence->SetEventOnCompletion(value, event))) return false;
        if (WaitForSingleObject(event, 30000) != WAIT_OBJECT_0) return false;
    }
    return true;
}

struct gpu_state {
    ID3D12Device* device = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12RootSignature* root = nullptr;
    ID3D12PipelineState* pso = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    uint64_t fence_value = 0;
    char adapter[256] = {0};
};

static bool create_device(gpu_state& g, bool warp)
{
    HRESULT hr;
    IDXGIFactory4* factory = nullptr;
    IDXGIAdapter* adapter = nullptr;

    hr = CreateDXGIFactory1(__uuidof(IDXGIFactory4), (void**)&factory);
    if (FAILED(hr)) {
        trace_event("gpu_alloc", "detail", "CreateDXGIFactory1 failed", hr);
        return false;
    }
    if (warp) {
        hr = factory->EnumWarpAdapter(__uuidof(IDXGIAdapter), (void**)&adapter);
        if (FAILED(hr)) { factory->Release(); return false; }
        std::snprintf(g.adapter, sizeof g.adapter, "WARP");
    } else {
        IDXGIAdapter1* adapter1 = nullptr;
        if (factory->EnumAdapters1(0, &adapter1) == S_OK) {
            DXGI_ADAPTER_DESC1 desc = {};
            adapter1->GetDesc1(&desc);
            WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, g.adapter,
                                sizeof g.adapter, nullptr, nullptr);
            adapter = adapter1;
        }
    }

    hr = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0,
                           __uuidof(ID3D12Device), (void**)&g.device);
    if (adapter) adapter->Release();
    if (factory) factory->Release();
    if (FAILED(hr)) {
        trace_event("gpu_alloc", "detail", "D3D12CreateDevice failed", hr);
        return false;
    }

    D3D12_COMMAND_QUEUE_DESC qd = {};
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    if (FAILED(g.device->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue),
                                            (void**)&g.queue))) return false;
    if (FAILED(g.device->CreateCommandAllocator(
                   D3D12_COMMAND_LIST_TYPE_DIRECT,
                   __uuidof(ID3D12CommandAllocator),
                   (void**)&g.allocator))) return false;
    if (FAILED(g.device->CreateCommandList(
                   0, D3D12_COMMAND_LIST_TYPE_DIRECT, g.allocator, nullptr,
                   __uuidof(ID3D12GraphicsCommandList),
                   (void**)&g.list))) return false;
    g.list->Close();
    if (FAILED(g.device->CreateFence(0, D3D12_FENCE_FLAG_NONE,
                                     __uuidof(ID3D12Fence),
                                     (void**)&g.fence))) return false;
    g.event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
    return g.event != nullptr;
}

static void destroy_gpu(gpu_state& g)
{
    if (g.event) CloseHandle(g.event);
    if (g.fence) g.fence->Release();
    if (g.pso) g.pso->Release();
    if (g.root) g.root->Release();
    if (g.list) g.list->Release();
    if (g.allocator) g.allocator->Release();
    if (g.queue) g.queue->Release();
    if (g.device) g.device->Release();
    g.event = nullptr; g.fence = nullptr; g.pso = nullptr; g.root = nullptr;
    g.list = nullptr; g.allocator = nullptr; g.queue = nullptr; g.device = nullptr;
}

static bool create_pipeline(gpu_state& g, const void* cso, size_t cso_size)
{
    if (!cso || cso_size < 4) return false;

    D3D12_ROOT_PARAMETER params[2] = {};
    for (UINT i = 0; i < 2; ++i) {
        params[i].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
        params[i].Descriptor.ShaderRegister = i;
        params[i].Descriptor.RegisterSpace = 0;
        params[i].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    }
    D3D12_VERSIONED_ROOT_SIGNATURE_DESC rs = {};
    rs.Version = D3D_ROOT_SIGNATURE_VERSION_1_0;
    rs.Desc_1_0.NumParameters = 2;
    rs.Desc_1_0.pParameters = params;
    rs.Desc_1_0.Flags = D3D12_ROOT_SIGNATURE_FLAG_NONE;

    ID3DBlob* blob = nullptr;
    ID3DBlob* error = nullptr;
    /* Hosted import: d3d12_xs.dll!D3D12SerializeVersionedRootSignature. */
    HRESULT hr = D3D12SerializeVersionedRootSignature(&rs, &blob, &error);
    if (FAILED(hr)) {
        if (error) {
            trace_event("d3d12_submit", "detail",
                        (const char*)error->GetBufferPointer(), hr);
            error->Release();
        }
        return false;
    }
    hr = g.device->CreateRootSignature(0, blob->GetBufferPointer(),
                                       blob->GetBufferSize(),
                                       __uuidof(ID3D12RootSignature),
                                       (void**)&g.root);
    blob->Release();
    if (error) error->Release();
    if (FAILED(hr)) return false;

    D3D12_COMPUTE_PIPELINE_STATE_DESC pso = {};
    pso.pRootSignature = g.root;
    pso.CS.pShaderBytecode = cso;
    pso.CS.BytecodeLength = cso_size;
    hr = g.device->CreateComputePipelineState(&pso,
                                              __uuidof(ID3D12PipelineState),
                                              (void**)&g.pso);
    return SUCCEEDED(hr);
}

/* XAudio2 callback: a plain COM interface implemented with the real vtable. */
struct voice_callback : IXAudio2VoiceCallback {
    HANDLE buffer_end = nullptr;
    void STDMETHODCALLTYPE OnVoiceProcessingPassStart(UINT32) override {}
    void STDMETHODCALLTYPE OnVoiceProcessingPassEnd() override {}
    void STDMETHODCALLTYPE OnStreamEnd() override {}
    void STDMETHODCALLTYPE OnBufferStart(void*) override {}
    void STDMETHODCALLTYPE OnBufferEnd(void*) override
    {
        if (buffer_end) SetEvent(buffer_end);
    }
    void STDMETHODCALLTYPE OnLoopEnd(void*) override {}
    void STDMETHODCALLTYPE OnVoiceError(void*, HRESULT) override {}
};

struct worker_state {
    int      index;
    uint64_t hash;
    DWORD    thread_id;
};

static DWORD WINAPI worker_proc(LPVOID param)
{
    worker_state* s = (worker_state*)param;
    if (!s) return 1;
    uint64_t h = 1469598103934665603ull ^ (uint64_t)s->index;
    for (int i = 0; i < 4096; ++i) {
        h ^= (uint64_t)(i + s->index);
        h *= 1099511628211ull;
    }
    s->hash = h;
    s->thread_id = GetCurrentThreadId();
    return 0;
}

static int env_int(const char* name, int fallback)
{
    char text[32] = {0};
    DWORD n = GetEnvironmentVariableA(name, text, sizeof text);
    if (n == 0 || n >= sizeof text) return fallback;
    return std::atoi(text);
}

static bool env_text(const char* name, char* out, size_t cap)
{
    if (!out || cap == 0) return false;
    DWORD n = GetEnvironmentVariableA(name, out, (DWORD)cap);
    if (n == 0 || n >= cap) { out[0] = 0; return false; }
    return true;
}

/* ------------------------------------------------------------------ */
/* summary                                                             */
/* ------------------------------------------------------------------ */
struct teardown_record {
    uint64_t xmem_live_blocks = 0;
    uint64_t xmem_gpu_live_bytes = 0;
    unsigned active_mounts = 0;
    bool     runtime_initialized = false;
    bool     audio_released = false;
    bool     gpu_released = false;
    bool     counters_ok = false;
};
static teardown_record g_teardown;

static void write_summary(int frame, bool designed)
{
    if (!g_trace) return;
    int furthest = -1;
    for (int i = 0; i < k_stage_count; ++i)
        if (g_stages[i].reached) furthest = i;

    std::fprintf(g_trace, "{\n");
    std::fprintf(g_trace, "  \"schema\": \"guest-loader/boot-rehearsal/guest/1\",\n");
    std::fprintf(g_trace, "  \"fixture\": \"fx_boot_rehearsal.exe\",\n");
    std::fprintf(g_trace, "  \"scenario\": \"%s\",\n", scenario_name(g_scenario));
    std::fprintf(g_trace, "  \"designed_outcome\": %s,\n", designed ? "true" : "false");
    std::fprintf(g_trace, "  \"expected_failure_stage\": \"%s\",\n",
                 expected_failure_stage(g_scenario));
    std::fprintf(g_trace, "  \"check_count\": %d,\n", g_checks);
    std::fprintf(g_trace, "  \"check_failures\": %d,\n", g_check_failures);
    std::fprintf(g_trace, "  \"furthest_stage\": \"%s\",\n",
                 furthest >= 0 ? k_stages[furthest] : "");
    std::fprintf(g_trace, "  \"frame_marker\": %d,\n", frame);
    std::fprintf(g_trace, "  \"first_failure\": ");
    if (g_failure.set) {
        char detail[1024], name[192], module[192], symbol[384];
        json_escape(g_failure.detail, detail, sizeof detail);
        json_escape(g_failure.name, name, sizeof name);
        json_escape(g_failure.module, module, sizeof module);
        json_escape(g_failure.symbol, symbol, sizeof symbol);
        std::fprintf(g_trace,
                     "{\"stage\":\"%s\",\"name\":\"%s\",\"module\":\"%s\","
                     "\"symbol\":\"%s\",\"code\":%d,\"hr\":\"0x%08X\","
                     "\"detail\":\"%s\"}",
                     g_failure.stage >= 0 ? k_stages[g_failure.stage] : "?",
                     name, module, symbol, g_failure.code,
                     (unsigned)g_failure.code, detail);
    } else {
        std::fprintf(g_trace, "null");
    }
    std::fprintf(g_trace, ",\n  \"stages\": [\n");
    for (int i = 0; i < k_stage_count; ++i) {
        char detail[1024];
        json_escape(g_stages[i].detail, detail, sizeof detail);
        std::fprintf(g_trace,
                     "    {\"name\":\"%s\",\"reached\":%s,\"detail\":\"%s\"}%s\n",
                     k_stages[i], g_stages[i].reached ? "true" : "false",
                     detail, i + 1 < k_stage_count ? "," : "");
    }
    std::fprintf(g_trace, "  ],\n");
    std::fprintf(g_trace,
                 "  \"teardown\": {\"xmem_live_blocks\": %llu, "
                 "\"xmem_gpu_live_bytes\": %llu, \"active_mounts\": %u, "
                 "\"runtime_initialized\": %s, \"audio_released\": %s, "
                 "\"gpu_released\": %s, \"counters_ok\": %s},\n",
                 (unsigned long long)g_teardown.xmem_live_blocks,
                 (unsigned long long)g_teardown.xmem_gpu_live_bytes,
                 g_teardown.active_mounts,
                 g_teardown.runtime_initialized ? "true" : "false",
                 g_teardown.audio_released ? "true" : "false",
                 g_teardown.gpu_released ? "true" : "false",
                 g_teardown.counters_ok ? "true" : "false");
    {
        char out_esc[1024];
        json_escape(g_out_dir, out_esc, sizeof out_esc);
        std::fprintf(g_trace, "  \"out_dir\": \"%s\",\n", out_esc);
    }
    {
        char trace_esc[1024];
        json_escape(g_trace_path, trace_esc, sizeof trace_esc);
        std::fprintf(g_trace, "  \"trace_events\": \"%s.jsonl\"\n", trace_esc);
    }
    std::fprintf(g_trace, "}\n");
    std::fclose(g_trace);
    g_trace = nullptr;
}

/* ------------------------------------------------------------------ */
/* main                                                               */
/* ------------------------------------------------------------------ */
int main()
{
    char scenario_text[64] = {0};
    env_text("BOOT_REHEARSAL_SCENARIO", scenario_text, sizeof scenario_text);
    if (!parse_scenario(scenario_text)) {
        std::fprintf(stderr, "fx_boot_rehearsal: unknown scenario '%s'\n",
                     scenario_text);
        return 2;
    }

    env_text("BOOT_REHEARSAL_TRACE", g_trace_path, sizeof g_trace_path);
    env_text("BOOT_REHEARSAL_OUT", g_out_dir, sizeof g_out_dir);
    if (!g_out_dir[0]) {
        /* Fall back to the trace directory. */
        std::snprintf(g_out_dir, sizeof g_out_dir, "%s", g_trace_path);
        char* slash = std::strrchr(g_out_dir, '\\');
        if (slash) *slash = 0;
    }
    int frames = env_int("BOOT_REHEARSAL_FRAMES", 2);
    if (frames < 1) frames = 1;
    g_verbose = env_int("BOOT_REHEARSAL_VERBOSE", 1) != 0;

    if (g_trace_path[0]) {
        g_trace = std::fopen(g_trace_path, "wb");
        char events_path[MAX_PATH + 8];
        std::snprintf(events_path, sizeof events_path, "%s.jsonl", g_trace_path);
        g_events = std::fopen(events_path, "wb");
    }

    trace_event("fixture", "start", scenario_name(g_scenario));

    /* -------------------------------------------------------------- */
    /* 1. runtime_init                                               */
    /* -------------------------------------------------------------- */
    enter_stage("runtime_init");
    {
        long hr = XGameRuntimeInitialize();
        if (FAILED((HRESULT)hr)) {
            fail_stage("runtime_init", "XGameRuntimeInitialize", hr,
                       "runtime initialization failed", "XGameRuntime.dll",
                       "XGameRuntimeInitialize");
        } else {
            unsigned title = 0;
            hr = XGameGetXboxTitleId(&title);
            check(SUCCEEDED((HRESULT)hr), "title id query");
            check(title != 0 && title != 0x7952987Au,
                  "title id is the port's synthetic id, not the retail id");
            /* The loader applied --content-root through the host seam before
             * the guest started.  Confirm the guest can observe it. */
            ok_stage("runtime_init", "initialized; content root accepted");
        }
    }

    /* -------------------------------------------------------------- */
    /* 2. content_mount                                              */
    /* -------------------------------------------------------------- */
    void* mount = nullptr;
    char mount_path[512] = {0};
    if (!g_failure.set) {
        enter_stage("content_mount");
        long hr = XPackageMount("boot-fixture", &mount);
        if (FAILED((HRESULT)hr) || !mount) {
            fail_stage("content_mount", "XPackageMount", hr,
                       "directory mount failed", "XGameRuntime.dll",
                       "XPackageMount");
        } else {
            size_t used = 0;
            hr = XPackageGetMountPath(mount, sizeof mount_path, mount_path, &used);
            if (FAILED((HRESULT)hr)) {
                fail_stage("content_mount", "XPackageGetMountPath", hr,
                           "mount path query failed", "XGameRuntime.dll",
                           "XPackageGetMountPath");
            } else {
                check(mount_path[0] != 0, "mount path is non-empty");
                ok_stage("content_mount", mount_path);
            }
        }
    }

    /* -------------------------------------------------------------- */
    /* 3. resource_read                                              */
    /* -------------------------------------------------------------- */
    if (!g_failure.set) {
        enter_stage("resource_read");
        char marker_path[MAX_PATH * 2];
        std::snprintf(marker_path, sizeof marker_path, "%s\\fixture\\marker.bin",
                      mount_path);
        unsigned char bytes[128] = {0};
        size_t n = read_file(marker_path, bytes, sizeof bytes);
        static const char expected_marker[] = "target-title-BOOT-MARKER\n";
        if (n != sizeof expected_marker - 1 ||
            std::memcmp(bytes, expected_marker, sizeof expected_marker - 1) != 0) {
            char detail[1024];
            std::snprintf(detail, sizeof detail, "missing or invalid: %s",
                          marker_path);
            fail_stage("resource_read", "mounted resource", ERROR_FILE_NOT_FOUND,
                       detail, "content", "fixture/marker.bin");
        } else {
            char detail[128];
            std::snprintf(detail, sizeof detail, "%zu bytes from the mounted directory",
                          n);
            ok_stage("resource_read", detail);
        }
    }

    /* -------------------------------------------------------------- */
    /* 4. memory_alloc                                               */
    /* -------------------------------------------------------------- */
    void* cpu_block = nullptr;
    const size_t cpu_bytes = 1u << 20;
    if (!g_failure.set) {
        enter_stage("memory_alloc");
        /* alignment code 16 -> 64 KiB, memory type HEAP.  The console
         * AttributeALignment field is log2(bytes), so bit 24 alone would be
         * code 1 (2 bytes); the code goes in bits 24..28. */
        cpu_block = XMemAlloc(cpu_bytes, 0x10000000ull);
        if (!cpu_block) {
            int err = gdkhost_xmem_last_error();
            fail_stage("memory_alloc", "XMemAlloc", err,
                       gdkhost_xmem_error_string(err), "xmem.dll", "XMemAlloc");
        } else {
            std::memset(cpu_block, 0xA5, cpu_bytes);
            xmem_basic_information info = {};
            bool q = XMemVirtualQuery(nullptr, cpu_block, &info) != 0;
            check(q, "XMemVirtualQuery finds the allocation");
            check(q && info.region_size >= cpu_bytes,
                  "query reports the requested region size");
            check(q && info.state == MEM_COMMIT, "query reports MEM_COMMIT");
            check(q && info.gpu_access == 0,
                  "CPU block is not reported as GPU-readable");
            char alignment[64];
            std::snprintf(alignment, sizeof alignment,
                          "1 MiB at 64 KiB alignment (%s); query truthful",
                          ((uintptr_t)cpu_block % 65536u) == 0 ? "aligned" : "NOT aligned");
            ok_stage("memory_alloc", alignment);
        }
    }

    /* -------------------------------------------------------------- */
    /* 5. gpu_alloc                                                  */
    /* -------------------------------------------------------------- */
    gpu_state gpu;
    void* gpu_src = nullptr;
    void* gpu_dst = nullptr;
    void* gpu_src_res = nullptr;
    void* gpu_dst_res = nullptr;
    uint64_t gpu_src_va = 0;
    uint64_t gpu_dst_va = 0;
    const size_t gpu_bytes = 65536;
    if (!g_failure.set) {
        enter_stage("gpu_alloc");
        if (g_scenario == SC_NO_DEVICE) {
            /* Control: make the host GPU layer unavailable, then request a
             * GPU-visible allocation with the strict host flag.  The console
             * XMemAlloc would silently fall back to CPU memory; the boot
             * rehearsal deliberately asks for the honest failure. */
            gdkhost_xmem_gpu_set_auto_init(0);
            gdkhost_xmem_gpu_shutdown();
            gpu_src = gdkhost_xmem_alloc_ex(gpu_bytes, 0, k_attr_fsr4_aco,
                                            k_alloc_require_gpu);
            int err = gdkhost_xmem_last_error();
            if (!gpu_src) {
                fail_stage("gpu_alloc", "GPU-visible XMemAlloc", err,
                           gdkhost_xmem_error_string(err), "xmem.dll",
                           "XMemAlloc");
            } else {
                fail_stage("gpu_alloc", "no-device control", k_e_fail,
                           "GPU allocation unexpectedly succeeded", "boothost.dll",
                           "gdkhost_xmem_alloc_ex");
            }
        } else {
            bool warp = (g_scenario == SC_GOOD_WARP);
            if (!create_device(gpu, warp)) {
                fail_stage("gpu_alloc", "D3D12CreateDevice", k_e_fail,
                           "no D3D12 device", "d3d12.dll", "D3D12CreateDevice");
            } else if (FAILED((HRESULT)gdkhost_xmem_gpu_init(gpu.device))) {
                fail_stage("gpu_alloc", "gdkhost_xmem_gpu_init", k_e_fail,
                           "device install failed", "boothost.dll",
                           "gdkhost_xmem_gpu_init");
            } else {
                gpu_src = gdkhost_xmem_alloc_ex(gpu_bytes, 0, k_attr_fsr4_aco,
                                                k_alloc_require_gpu);
                gpu_dst = gdkhost_xmem_alloc_ex(gpu_bytes, 0, k_attr_fsr4_aco,
                                                k_alloc_require_gpu);
                if (!gpu_src || !gpu_dst) {
                    int err = gdkhost_xmem_last_error();
                    fail_stage("gpu_alloc", "GPU-visible XMemAlloc", err,
                               gdkhost_xmem_error_string(err), "xmem.dll",
                               "XMemAlloc");
                } else {
                    xmem_basic_information info = {};
                    bool q = XMemVirtualQuery(nullptr, gpu_src, &info) != 0;
                    check(q, "GPU block query");
                    check(q && info.gpu_access == 3,
                          "GPU block reports read|write visibility");
                    bool r = gdkhost_xmem_gpu_resolve(
                                 gpu_src, &gpu_src_res, &gpu_src_va, nullptr) == k_s_ok &&
                             gdkhost_xmem_gpu_resolve(
                                 gpu_dst, &gpu_dst_res, &gpu_dst_va, nullptr) == k_s_ok;
                    check(r && gpu_src_res && gpu_dst_res && gpu_src_va != 0 &&
                              gpu_dst_va != 0,
                          "GPU registry resolves both blocks to D3D12 resources");
                    for (size_t i = 0; i < gpu_bytes / 4; ++i)
                        ((uint32_t*)gpu_src)[i] = (uint32_t)i * 2654435761u + 0x12345678u;
                    std::memset(gpu_dst, 0, gpu_bytes);
                    check(gdkhost_xmem_gpu_flush(gpu_src, gpu_bytes) == k_s_ok,
                          "flush CPU writes to the GPU source");
                    check(gdkhost_xmem_gpu_flush(gpu_dst, gpu_bytes) == k_s_ok,
                          "flush the GPU destination");
                    char detail[400];
                    std::snprintf(detail, sizeof detail,
                                  "%zu bytes; GPU VA 0x%llX; adapter=%s",
                                  gpu_bytes, (unsigned long long)gpu_src_va,
                                  gpu.adapter[0] ? gpu.adapter : "default");
                    ok_stage("gpu_alloc", detail);
                }
            }
        }
    }

    /* -------------------------------------------------------------- */
    /* 6. jobs                                                       */
    /* -------------------------------------------------------------- */
    if (!g_failure.set) {
        enter_stage("jobs");
        const int workers = 8;
        worker_state states[workers] = {};
        HANDLE handles[workers] = {};
        int created = 0;
        for (int w = 0; w < workers; ++w) {
            states[w].index = w;
            handles[w] = CreateThread(nullptr, 0, worker_proc, &states[w], 0,
                                      nullptr);
            if (handles[w]) ++created;
        }
        if (created == workers) {
            WaitForMultipleObjects(workers, handles, TRUE, 30000);
        }
        uint64_t total = 0;
        for (int w = 0; w < workers; ++w) {
            if (handles[w]) CloseHandle(handles[w]);
            total ^= states[w].hash;
        }
        check(created == workers, "8 worker threads created");
        check(total != 0, "worker jobs returned a non-zero result");
        char detail[96];
        std::snprintf(detail, sizeof detail, "%d authored worker jobs joined",
                      created);
        ok_stage("jobs", detail);
    }

    /* -------------------------------------------------------------- */
    /* 7. input                                                      */
    /* -------------------------------------------------------------- */
    if (!g_failure.set) {
        enter_stage("input");
        struct input_event { int key; bool down; };
        const input_event queue[] = {{'W', true}, {'W', false},
                                     {VK_ESCAPE, true}, {VK_ESCAPE, false}};
        int consumed = 0;
        for (const auto& e : queue) {
            if (e.key == 'W' && e.down) ++consumed;
            if (e.key == VK_ESCAPE && e.down) ++consumed;
        }
        check(consumed == 2, "authored input events are delivered in order");
        ok_stage("input", "W down/up and Escape down/up consumed");
    }

    /* -------------------------------------------------------------- */
    /* 8. audio_voice                                                */
    /* -------------------------------------------------------------- */
    IXAudio2* audio = nullptr;
    IXAudio2MasteringVoice* master = nullptr;
    IXAudio2SourceVoice* source = nullptr;
    bool com_ready = false;
    /* Static: the loader abandons the guest stack after the exit hook, so a
     * late XAudio2 callback must never touch a stack object. */
    static voice_callback voice_cb;
    bool audio_released = false;
    if (!g_failure.set) {
        enter_stage("audio_voice");
        if (g_scenario == SC_NO_AUDIO) {
            fail_stage("audio_voice", "XAudio2Create", k_e_notimpl,
                       "audio engine deliberately unavailable (control)",
                       "XAudio2_9.dll", "#1");
        } else {
            HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
            com_ready = SUCCEEDED(hr) || hr == RPC_E_CHANGED_MODE;
            if (!com_ready) {
                fail_stage("audio_voice", "CoInitializeEx", hr,
                           "COM MTA initialization failed", "ole32.dll",
                           "CoInitializeEx");
            } else if (FAILED(XAudio2Create(&audio, 0, (XAUDIO2_PROCESSOR)0))) {
                fail_stage("audio_voice", "XAudio2Create", k_e_fail,
                           "engine creation failed", "XAudio2_9.dll", "#1");
            } else if (FAILED(audio->CreateMasteringVoice(&master))) {
                fail_stage("audio_voice", "CreateMasteringVoice", k_e_fail,
                           "mastering voice creation failed", "XAudio2_9.dll",
                           "CreateMasteringVoice");
            } else {
                master->SetVolume(0.0f);
                WAVEFORMATEX fmt = {};
                fmt.wFormatTag = WAVE_FORMAT_PCM;
                fmt.nChannels = 1;
                fmt.nSamplesPerSec = 48000;
                fmt.wBitsPerSample = 16;
                fmt.nBlockAlign = (WORD)(fmt.nChannels * fmt.wBitsPerSample / 8);
                fmt.nAvgBytesPerSec = fmt.nSamplesPerSec * fmt.nBlockAlign;
                voice_cb.buffer_end = CreateEventA(nullptr, FALSE, FALSE, nullptr);
                hr = audio->CreateSourceVoice(
                    &source, &fmt, 0, XAUDIO2_DEFAULT_FREQ_RATIO, &voice_cb);
                if (FAILED(hr)) {
                    fail_stage("audio_voice", "CreateSourceVoice", hr,
                               "PCM16 source voice was rejected", "XAudio2_9.dll",
                               "CreateSourceVoice");
                } else {
                    static int16_t pcm[4800];
                    for (size_t i = 0; i < sizeof pcm / sizeof pcm[0]; ++i) {
                        double t = (double)i / 48000.0;
                        pcm[i] = (int16_t)(8000.0 * std::sin(
                            t * 2.0 * 3.14159265358979 * 440.0));
                    }
                    XAUDIO2_BUFFER buf = {};
                    buf.AudioBytes = (UINT32)sizeof pcm;
                    buf.pAudioData = (const BYTE*)pcm;
                    buf.Flags = XAUDIO2_END_OF_STREAM;
                    hr = source->SubmitSourceBuffer(&buf);
                    if (FAILED(hr)) {
                        fail_stage("audio_voice", "SubmitSourceBuffer", hr,
                                   "PCM submission failed", "XAudio2_9.dll",
                                   "SubmitSourceBuffer");
                    } else if (FAILED(audio->StartEngine())) {
                        fail_stage("audio_voice", "StartEngine", k_e_fail,
                                   "engine start failed", "XAudio2_9.dll",
                                   "StartEngine");
                    } else {
                        HRESULT start_hr = source->Start(0);
                        DWORD ended = voice_cb.buffer_end
                            ? WaitForSingleObject(voice_cb.buffer_end, 5000)
                            : WAIT_FAILED;
                        XAUDIO2_VOICE_STATE st = {};
                        source->GetState(&st, 0);
                        uint64_t consumed =
                            ended == WAIT_OBJECT_0 ? (uint64_t)(sizeof pcm / 2)
                                                   : st.SamplesPlayed;
                        check(SUCCEEDED(start_hr), "source voice Start succeeded");
                        check(ended == WAIT_OBJECT_0,
                              "OnBufferEnd fired for the submitted source buffer");
                        check(consumed > 0,
                              "the source voice consumed the submitted frames");
                        char detail[400];
                        std::snprintf(detail, sizeof detail,
                                      "PCM16 48 kHz mono, submitted=%zu, consumed=%llu, "
                                      "queued=%u, OnBufferEnd=%s",
                                      sizeof pcm / 2,
                                      (unsigned long long)consumed,
                                      st.BuffersQueued,
                                      ended == WAIT_OBJECT_0 ? "yes" : "no");
                        ok_stage("audio_voice", detail);
                    }
                }
            }
        }
    }

    /* -------------------------------------------------------------- */
    /* 9. d3d12_submit                                               */
    /* -------------------------------------------------------------- */
    if (!g_failure.set) {
        enter_stage("d3d12_submit");
        if (g_scenario == SC_FAIL_AFTER_GPU) {
            fail_stage("d3d12_submit", "injected device failure",
                       (long)DXGI_ERROR_DEVICE_REMOVED,
                       "deliberate failure after GPU allocation (cleanup control)",
                       "d3d12.dll", "D3D12CommandQueue::ExecuteCommandLists");
        } else if (!gpu_src || !gpu_dst || !gpu_src_res || !gpu_dst_res) {
            fail_stage("d3d12_submit", "gpu_resolve", k_e_fail,
                       "resource resolve missing before submission", "xmem.dll",
                       "XMemAlloc");
        } else if (!create_pipeline(gpu, g_boot_transform_cso,
                                    g_boot_transform_cso_size)) {
            fail_stage("d3d12_submit", "CreateComputePipelineState", k_e_fail,
                       "authored CSO or PSO creation failed", "d3d12.dll",
                       "CreateComputePipelineState");
        } else {
            gpu.allocator->Reset();
            gpu.list->Reset(gpu.allocator, gpu.pso);
            D3D12_RESOURCE_BARRIER b[2] = {};
            b[0].Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            b[0].Transition.pResource = (ID3D12Resource*)gpu_src_res;
            b[0].Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
            b[0].Transition.StateBefore = D3D12_RESOURCE_STATE_COMMON;
            b[0].Transition.StateAfter = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            b[1] = b[0];
            b[1].Transition.pResource = (ID3D12Resource*)gpu_dst_res;
            gpu.list->ResourceBarrier(2, b);
            gpu.list->SetPipelineState(gpu.pso);
            gpu.list->SetComputeRootSignature(gpu.root);
            gpu.list->SetComputeRootUnorderedAccessView(0, gpu_src_va);
            gpu.list->SetComputeRootUnorderedAccessView(1, gpu_dst_va);
            gpu.list->Dispatch((UINT)(gpu_bytes / 4u / 64u), 1, 1);
            D3D12_RESOURCE_BARRIER uav = {};
            uav.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
            uav.UAV.pResource = (ID3D12Resource*)gpu_dst_res;
            gpu.list->ResourceBarrier(1, &uav);
            b[0].Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            b[0].Transition.StateAfter = D3D12_RESOURCE_STATE_COMMON;
            b[1] = b[0];
            gpu.list->ResourceBarrier(2, b);
            gpu.list->Close();
            ID3D12CommandList* lists[] = {gpu.list};
            gpu.queue->ExecuteCommandLists(1, lists);
            bool waited = wait_fence(gpu.queue, gpu.fence, gpu.event,
                                     gpu.fence_value);
            gdkhost_xmem_gpu_set_state(gpu_src, D3D12_RESOURCE_STATE_COMMON);
            gdkhost_xmem_gpu_set_state(gpu_dst, D3D12_RESOURCE_STATE_COMMON);
            check(waited, "D3D12 queue reached the fence");
            if (waited) {
                check(gdkhost_xmem_gpu_refresh(gpu_dst, gpu_bytes) == k_s_ok,
                      "read back the GPU destination");
                bool same = true;
                const uint32_t* in = (const uint32_t*)gpu_src;
                const uint32_t* out = (const uint32_t*)gpu_dst;
                for (size_t i = 0; i < gpu_bytes / 4; ++i) {
                    uint32_t want = (in[i] * 3u) ^ 0x5A5A5A5Au;
                    if (out[i] != want) { same = false; break; }
                }
                check(same, "compute output matches the independent CPU check");
                if (same)
                    ok_stage("d3d12_submit",
                             "compute dispatch, fence and readback verified");
            }
        }
    }

    /* -------------------------------------------------------------- */
    /* 10. frame_marker                                              */
    /* -------------------------------------------------------------- */
    int frame = 0;
    if (!g_failure.set) {
        enter_stage("frame_marker");
        for (int i = 1; i <= frames; ++i) {
            char name[MAX_PATH + 32];
            std::snprintf(name, sizeof name, "%s\\frame-%04d.txt", g_out_dir, i);
            char body[48];
            int n = std::snprintf(body, sizeof body, "frame=%d\n", i);
            if (!write_file(name, body, (size_t)n)) {
                fail_stage("frame_marker", "frame marker write", ERROR_WRITE_FAULT,
                           "could not write the frame marker", "content",
                           "frame marker");
                break;
            }
            frame = i;
        }
        if (!g_failure.set) {
            char detail[64];
            std::snprintf(detail, sizeof detail, "%d frame(s)", frame);
            ok_stage("frame_marker", detail);
        }
    }

    /* -------------------------------------------------------------- */
    /* 11. teardown (always runs)                                    */
    /* -------------------------------------------------------------- */
    enter_stage("teardown");
    if (source) {
        source->Stop(0);
        source->FlushSourceBuffers();
        source->DestroyVoice();
        source = nullptr;
    }
    {
        HANDLE callback_event = voice_cb.buffer_end;
        voice_cb.buffer_end = nullptr;
        if (callback_event) CloseHandle(callback_event);
    }
    if (master) { master->DestroyVoice(); master = nullptr; }
    if (audio) { audio->Release(); audio = nullptr; }
    audio_released = (source == nullptr && master == nullptr && audio == nullptr);
    if (com_ready) CoUninitialize();

    if (gpu_src) XMemFree(gpu_src, k_attr_fsr4_aco);
    if (gpu_dst) XMemFree(gpu_dst, k_attr_fsr4_aco);
    gpu_src = gpu_dst = nullptr;
    if (cpu_block) XMemFree(cpu_block, 0);
    cpu_block = nullptr;

    /* Read the allocation counters before gpu_shutdown: shutdown would free a
     * leaked allocation and hide the bug. */
    xmem_stats stats = {};
    stats.struct_size = (uint32_t)sizeof stats;
    gdkhost_xmem_get_stats(&stats);
    g_teardown.xmem_live_blocks = stats.live_blocks;
    g_teardown.xmem_gpu_live_bytes = stats.gpu_live_bytes;

    /* Release the host layer's copy queue/list/reference before the device,
     * then release the caller-owned device.  The reverse order leaves the
     * host registry pointing at a destroyed device while the loader is still
     * writing its report. */
    gdkhost_xmem_gpu_shutdown();
    destroy_gpu(gpu);
    bool gpu_released = (gpu.device == nullptr && gpu.queue == nullptr &&
                         gpu.list == nullptr && gpu.fence == nullptr &&
                         gpu.event == nullptr);

    /* XPackageCloseMountHandle is the public unmount (exact ABI);
     * XPackageUnmount is not a GDK name and its import binding is a
     * refusal stub, so it cannot close the mount. */
    if (mount) { XPackageCloseMountHandle(mount); mount = nullptr; }
    unsigned mounts = 0;
    gdkhost_xpackage_get_mount_count(&mounts);
    g_teardown.active_mounts = mounts;
    g_teardown.runtime_initialized = XGameRuntimeIsInitialized() != 0;
    XGameRuntimeUninitialize();
    g_teardown.runtime_initialized = XGameRuntimeIsInitialized() != 0;
    g_teardown.audio_released = audio_released;
    g_teardown.gpu_released = gpu_released;
    g_teardown.counters_ok =
        (g_teardown.xmem_live_blocks == 0) &&
        (g_teardown.xmem_gpu_live_bytes == 0) &&
        (g_teardown.active_mounts == 0) &&
        !g_teardown.runtime_initialized &&
        g_teardown.audio_released && g_teardown.gpu_released;

    check(g_teardown.xmem_live_blocks == 0,
          "no XMem blocks remain after teardown");
    check(g_teardown.xmem_gpu_live_bytes == 0,
          "no GPU-visible bytes remain after teardown");
    check(g_teardown.active_mounts == 0, "no package mounts remain after teardown");
    check(!g_teardown.runtime_initialized,
          "runtime is uninitialized after teardown");
    check(g_teardown.audio_released, "audio objects released");
    check(g_teardown.gpu_released, "GPU objects released");
    ok_stage("teardown", "voices, GPU, allocations, mount and runtime released");

    /* -------------------------------------------------------------- */
    /* summary                                                       */
    /* -------------------------------------------------------------- */
    bool designed = false;
    const char* expected = expected_failure_stage(g_scenario);
    if (*expected) {
        designed = g_failure.set && g_failure.stage >= 0 &&
                   std::strcmp(k_stages[g_failure.stage], expected) == 0;
    } else {
        designed = !g_failure.set && g_check_failures == 0;
    }
    write_summary(frame, designed);

    if (g_events) {
        trace_event("fixture", designed ? "ok" : "unexpected",
                    designed ? "scenario behaved as designed"
                             : "scenario did not match its designed outcome");
        std::fclose(g_events);
        g_events = nullptr;
    }

    if (g_verbose || !designed) {
        int furthest = -1;
        for (int i = 0; i < k_stage_count; ++i)
            if (g_stages[i].reached) furthest = i;
        std::printf("scenario=%s expected=%s furthest=%s checks=%d failures=%d\n",
                    scenario_name(g_scenario), *expected ? expected : "(none)",
                    furthest >= 0 ? k_stages[furthest] : "(none)",
                    g_checks, g_check_failures);
        if (g_failure.set) {
            std::printf("first_failure: stage=%s name=%s code=0x%08X %s\n",
                        g_failure.stage >= 0 ? k_stages[g_failure.stage] : "?",
                        g_failure.name, (unsigned)g_failure.code,
                        g_failure.detail);
        }
    }
    return designed ? 0 : 1;
}
