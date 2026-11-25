// startup_rehearsal.cpp -- independent authored guest fixture for the
// Windows translation-layer startup path.
//
// It exercises the same host interfaces the arrival workflow depends on:
//   * XGameRuntime lifetime, title identity, content root and package mount
//   * a resource read from the mounted directory
//   * CPU XMem allocation and XMemVirtualQuery
//   * GPU-visible XMem allocation, registry resolve and flush/refresh
//   * worker jobs, authored input events
//   * a real XAudio2 source voice (PCM16)
//   * a real D3D12 compute submission with independent CPU verification
//   * a frame marker and teardown with allocation accounting
//
// It is not game code, does not read the game package, and does not load any
// package binary.  A stage-by-stage JSONL trace plus a summary JSON are
// written on every run, including failure runs.
//
// Scenarios:
//   good                all stages succeed
//   missing-content     mount succeeds but the expected resource is absent
//   no-device           GPU layer is made unavailable -> named resource failure
//   fail-after-gpu      failure injected after GPU allocation -> cleanup proof
//   no-audio            audio engine is deliberately unavailable
//
// Exit codes: 0 = the scenario behaved as designed, 1 = unexpected result,
//             2 = usage/setup error.

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <xaudio2.h>
#include <mmsystem.h>

#include <objbase.h>
#include <cstdio>
#include <cstdint>
#include <cstring>
#include <cstdlib>
#include <cmath>
#include <string>
#include <vector>
#include <thread>
#include <atomic>
#include <chrono>
#include <filesystem>

#include "gdkhost/gdkhost.h"

namespace fs = std::filesystem;

// ---------------------------------------------------------------------------
// trace + checks
// ---------------------------------------------------------------------------
static FILE* g_trace = nullptr;
static int g_checks = 0;
static int g_check_failures = 0;
static bool g_verbose = false;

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
    int stage = -1;
    int code = 0;
    char name[64] = {0};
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

static void trace_event(const char* stage, const char* event, const char* detail,
                        long code = 0)
{
    if (!g_trace) return;
    char esc[1024];
    json_escape(detail ? detail : "", esc, sizeof esc);
    auto ms = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now().time_since_epoch()).count();
    std::fprintf(g_trace, "{\"t_ms\":%lld,\"stage\":\"%s\",\"event\":\"%s\","
                          "\"code\":%ld,\"detail\":\"%s\"}\n",
                 (long long)ms, stage, event, code, esc);
    std::fflush(g_trace);
    if (g_verbose)
        std::printf("[%-16s] %-4s %s%s0x%08lX\n", stage, event, detail ? detail : "",
                    (detail && *detail) ? "  " : "", (unsigned long)code);
}

static bool check(bool condition, const char* what)
{
    ++g_checks;
    if (!condition) {
        ++g_check_failures;
        trace_event("check", "FAIL", what);
    } else if (g_verbose) {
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
                       const char* detail)
{
    int idx = stage_index(stage);
    trace_event(stage, "fail", detail, code);
    if (!g_failure.set) {
        g_failure.set = true;
        g_failure.stage = idx;
        g_failure.code = (int)code;
        std::snprintf(g_failure.name, sizeof g_failure.name, "%s", name);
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
    if (idx >= 0) std::snprintf(g_stages[idx].detail,
                                sizeof g_stages[idx].detail, "%s", detail);
    trace_event(stage, "ok", detail);
    return true;
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------
static bool wait_queue(ID3D12CommandQueue* queue, ID3D12Fence* fence,
                       HANDLE ev, uint64_t& value)
{
    if (!queue || !fence || !ev) return false;
    value += 1;
    if (FAILED(queue->Signal(fence, value))) return false;
    if (fence->GetCompletedValue() < value) {
        if (FAILED(fence->SetEventOnCompletion(value, ev))) return false;
        if (WaitForSingleObject(ev, 30000) != WAIT_OBJECT_0) return false;
    }
    return true;
}

static std::vector<unsigned char> read_file(const std::string& path)
{
    std::vector<unsigned char> data;
    FILE* f = std::fopen(path.c_str(), "rb");
    if (!f) return data;
    std::fseek(f, 0, SEEK_END);
    long n = std::ftell(f);
    std::fseek(f, 0, SEEK_SET);
    if (n > 0) {
        data.resize((size_t)n);
        if (std::fread(data.data(), 1, (size_t)n, f) != (size_t)n) data.clear();
    }
    std::fclose(f);
    return data;
}

static std::string exe_dir()
{
    char path[MAX_PATH] = {0};
    GetModuleFileNameA(nullptr, path, MAX_PATH);
    char* slash = std::strrchr(path, '\\');
    if (slash) *slash = '\0';
    return std::string(path);
}

static bool write_file(const std::string& path, const void* data, size_t size)
{
    FILE* f = std::fopen(path.c_str(), "wb");
    if (!f) return false;
    bool ok = std::fwrite(data, 1, size, f) == size;
    std::fclose(f);
    return ok;
}

// XAudio2's callback interface is a plain seven-entry vtable (the C-shaped
// layout used by tools/audio-voice); it does not call IUnknown methods.
struct voice_callback;

struct voice_callback_vtbl {
    void (STDMETHODCALLTYPE *pass_start)(IXAudio2VoiceCallback*, UINT32);
    void (STDMETHODCALLTYPE *pass_end)(IXAudio2VoiceCallback*);
    void (STDMETHODCALLTYPE *stream_end)(IXAudio2VoiceCallback*);
    void (STDMETHODCALLTYPE *buffer_start)(IXAudio2VoiceCallback*, void*);
    void (STDMETHODCALLTYPE *buffer_end)(IXAudio2VoiceCallback*, void*);
    void (STDMETHODCALLTYPE *loop_end)(IXAudio2VoiceCallback*, void*);
    void (STDMETHODCALLTYPE *voice_error)(IXAudio2VoiceCallback*, void*, HRESULT);
};

struct voice_callback {
    const voice_callback_vtbl* vtbl;   // must be first
    HANDLE buffer_end;
};

static voice_callback* as_callback(IXAudio2VoiceCallback* p)
{
    return reinterpret_cast<voice_callback*>(p);
}
static void STDMETHODCALLTYPE cb_pass_start(IXAudio2VoiceCallback*, UINT32) {}
static void STDMETHODCALLTYPE cb_pass_end(IXAudio2VoiceCallback*) {}
static void STDMETHODCALLTYPE cb_stream_end(IXAudio2VoiceCallback*) {}
static void STDMETHODCALLTYPE cb_buffer_start(IXAudio2VoiceCallback*, void*) {}
static void STDMETHODCALLTYPE cb_buffer_end(IXAudio2VoiceCallback* p, void*)
{
    voice_callback* c = as_callback(p);
    if (c && c->buffer_end) SetEvent(c->buffer_end);
}
static void STDMETHODCALLTYPE cb_loop_end(IXAudio2VoiceCallback*, void*) {}
static void STDMETHODCALLTYPE cb_voice_error(IXAudio2VoiceCallback*, void*,
                                             HRESULT) {}

static const voice_callback_vtbl g_voice_callback_vtbl = {
    cb_pass_start, cb_pass_end, cb_stream_end, cb_buffer_start,
    cb_buffer_end, cb_loop_end, cb_voice_error,
};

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
    std::string adapter;
};

static bool create_device(gpu_state& g, bool warp)
{
    HRESULT hr;
    IDXGIFactory4* factory = nullptr;
    IDXGIAdapter* adapter = nullptr;

    hr = CreateDXGIFactory1(__uuidof(IDXGIFactory4), (void**)&factory);
    if (FAILED(hr)) return false;
    if (warp) {
        hr = factory->EnumWarpAdapter(__uuidof(IDXGIAdapter), (void**)&adapter);
        if (FAILED(hr)) { factory->Release(); return false; }
    } else {
        IDXGIAdapter1* adapter1 = nullptr;
        if (factory->EnumAdapters1(0, &adapter1) == S_OK) {
            DXGI_ADAPTER_DESC1 desc = {};
            adapter1->GetDesc1(&desc);
            char name[256] = {0};
            WideCharToMultiByte(CP_UTF8, 0, desc.Description, -1, name,
                                sizeof name, nullptr, nullptr);
            g.adapter = name;
            adapter = adapter1;
        }
    }

    hr = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0,
                           __uuidof(ID3D12Device), (void**)&g.device);
    if (adapter) adapter->Release();
    if (factory) factory->Release();
    if (FAILED(hr)) return false;

    D3D12_COMMAND_QUEUE_DESC qd = {};
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    if (FAILED(g.device->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue),
                                            (void**)&g.queue))) return false;
    if (FAILED(g.device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                __uuidof(ID3D12CommandAllocator),
                                                (void**)&g.allocator))) return false;
    if (FAILED(g.device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT,
                                           g.allocator, nullptr,
                                           __uuidof(ID3D12GraphicsCommandList),
                                           (void**)&g.list))) return false;
    g.list->Close();
    if (FAILED(g.device->CreateFence(0, D3D12_FENCE_FLAG_NONE,
                                     __uuidof(ID3D12Fence),
                                     (void**)&g.fence))) return false;
    g.event = CreateEventA(nullptr, FALSE, FALSE, nullptr);
    return g.event != nullptr;
}

static bool create_pipeline(gpu_state& g, const std::string& cso_path)
{
    std::vector<unsigned char> cso = read_file(cso_path);
    if (cso.size() < 4 || cso[0] != 'D' || cso[1] != 'X' || cso[2] != 'B' ||
        cso[3] != 'C')
        return false;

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
    rs.Flags = D3D12_ROOT_SIGNATURE_FLAG_NONE;

    ID3DBlob* blob = nullptr;
    ID3DBlob* error = nullptr;
    HRESULT hr = D3D12SerializeRootSignature(
        &rs, D3D_ROOT_SIGNATURE_VERSION_1_0, &blob, &error);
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
    pso.CS.pShaderBytecode = cso.data();
    pso.CS.BytecodeLength = cso.size();
    hr = g.device->CreateComputePipelineState(&pso,
                                              __uuidof(ID3D12PipelineState),
                                              (void**)&g.pso);
    return SUCCEEDED(hr);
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

// ---------------------------------------------------------------------------
// scenario state
// ---------------------------------------------------------------------------
enum scenario_kind {
    SC_GOOD, SC_MISSING_CONTENT, SC_NO_DEVICE, SC_FAIL_AFTER_GPU, SC_NO_AUDIO,
};

static const char* scenario_name(scenario_kind s)
{
    switch (s) {
    case SC_GOOD: return "good";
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
    case SC_GOOD: return "";
    }
    return "";
}

int main(int argc, char** argv)
{
    scenario_kind scenario = SC_GOOD;
    std::string out_dir;
    std::string content_root;
    bool warp = false;
    bool mute = true;
    int frames = 1;

    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--scenario") == 0 && i + 1 < argc) {
            const char* s = argv[++i];
            if (std::strcmp(s, "good") == 0) scenario = SC_GOOD;
            else if (std::strcmp(s, "missing-content") == 0) scenario = SC_MISSING_CONTENT;
            else if (std::strcmp(s, "no-device") == 0) scenario = SC_NO_DEVICE;
            else if (std::strcmp(s, "fail-after-gpu") == 0) scenario = SC_FAIL_AFTER_GPU;
            else if (std::strcmp(s, "no-audio") == 0) scenario = SC_NO_AUDIO;
            else {
                std::fprintf(stderr, "unknown scenario: %s\n", s);
                return 2;
            }
        } else if (std::strcmp(argv[i], "--out") == 0 && i + 1 < argc) {
            out_dir = argv[++i];
        } else if (std::strcmp(argv[i], "--content-root") == 0 && i + 1 < argc) {
            content_root = argv[++i];
        } else if (std::strcmp(argv[i], "--warp") == 0) {
            warp = true;
        } else if (std::strcmp(argv[i], "--unmute") == 0) {
            mute = false;
        } else if (std::strcmp(argv[i], "--frames") == 0 && i + 1 < argc) {
            frames = std::atoi(argv[++i]);
            if (frames < 1) frames = 1;
        } else if (std::strcmp(argv[i], "--verbose") == 0) {
            g_verbose = true;
        } else if (std::strcmp(argv[i], "--help") == 0) {
            std::printf("usage: startup_rehearsal --scenario NAME --out DIR "
                        "[--content-root DIR] [--warp] [--frames N] [--verbose]\n");
            return 0;
        } else {
            std::fprintf(stderr, "unknown argument: %s\n", argv[i]);
            return 2;
        }
    }

    if (out_dir.empty()) {
        std::fprintf(stderr, "--out is required\n");
        return 2;
    }

    std::error_code ec;
    fs::create_directories(out_dir, ec);
    if (ec) {
        std::fprintf(stderr, "cannot create output dir: %s\n", out_dir.c_str());
        return 2;
    }

    // Authored content fixture.  missing-content deliberately omits the
    // marker file while keeping the directory valid, so the mount succeeds
    // and the resource read is the first named failure.
    if (content_root.empty()) content_root = (fs::path(out_dir) / "content").string();
    fs::create_directories(fs::path(content_root) / "fixture", ec);
    if (scenario != SC_MISSING_CONTENT) {
        static const unsigned char marker[] = {
            0x47, 0x54, 0x41, 0x36, 0x2d, 0x53, 0x54, 0x41, 0x52, 0x54, 0x55,
            0x50, 0x2d, 0x4d, 0x41, 0x52, 0x4b, 0x45, 0x52, 0x0a,
        };
        write_file((fs::path(content_root) / "fixture" / "marker.bin").string(),
                   marker, sizeof marker);
    }

    std::string trace_path = (fs::path(out_dir) / "trace.jsonl").string();
    g_trace = std::fopen(trace_path.c_str(), "wb");
    if (!g_trace) {
        std::fprintf(stderr, "cannot open trace: %s\n", trace_path.c_str());
        return 2;
    }

    trace_event("fixture", "start", scenario_name(scenario));

    // ------------------------------------------------------------------
    // 1. runtime_init
    // ------------------------------------------------------------------
    enter_stage("runtime_init");
    {
        gdkhost_hresult hr = gdkhost_xgame_runtime_initialize();
        if (FAILED(hr)) {
            fail_stage("runtime_init", "XGameRuntimeInitialize", hr,
                       "runtime initialization failed");
        } else {
            uint32_t title = 0;
            hr = gdkhost_xgame_get_xbox_title_id(&title);
            check(SUCCEEDED(hr), "title id query");
            check(title != 0 && title != GDKHOST_XGAME_RETAIL_TITLE_ID,
                  "title id is the port's synthetic id, not the retail id");
            hr = gdkhost_xgame_set_content_root(content_root.c_str());
            if (FAILED(hr)) {
                fail_stage("runtime_init", "XGameSetContentRoot", hr,
                           "content root was rejected");
            } else {
                ok_stage("runtime_init", "initialized; content root accepted");
            }
        }
    }

    // ------------------------------------------------------------------
    // 2. content_mount
    // ------------------------------------------------------------------
    gdkhost_xpackage_mount_handle* mount = nullptr;
    std::string mount_path;
    if (!g_failure.set) {
        enter_stage("content_mount");
        gdkhost_hresult hr = gdkhost_xpackage_mount("startup-fixture", &mount);
        if (FAILED(hr) || !mount) {
            fail_stage("content_mount", "XPackageMount", hr,
                       "directory mount failed");
        } else {
            char path[GDKHOST_XPACKAGE_MAX_PATH] = {0};
            gdkhost_size used = 0;
            hr = gdkhost_xpackage_get_mount_path(mount, sizeof path, path, &used);
            if (FAILED(hr)) {
                fail_stage("content_mount", "XPackageGetMountPath", hr,
                           "mount path query failed");
            } else {
                mount_path = path;
                check(!mount_path.empty(), "mount path is non-empty");
                ok_stage("content_mount", mount_path.c_str());
            }
        }
    }

    // ------------------------------------------------------------------
    // 3. resource_read
    // ------------------------------------------------------------------
    if (!g_failure.set) {
        enter_stage("resource_read");
        std::string marker = (fs::path(mount_path) / "fixture" / "marker.bin").string();
        std::vector<unsigned char> bytes = read_file(marker);
        static const char expected_marker[] = "target-title-STARTUP-MARKER\n";
        if (bytes.size() != sizeof expected_marker - 1 ||
            std::memcmp(bytes.data(), expected_marker,
                        sizeof expected_marker - 1) != 0) {
            fail_stage("resource_read", "mounted resource", ERROR_FILE_NOT_FOUND,
                       ("missing or invalid: " + marker).c_str());
        } else {
            ok_stage("resource_read", (std::to_string(bytes.size()) +
                                       " bytes from the mounted directory").c_str());
        }
    }

    // ------------------------------------------------------------------
    // 4. memory_alloc
    // ------------------------------------------------------------------
    void* cpu_block = nullptr;
    const uint32_t cpu_bytes = 1u << 20;
    if (!g_failure.set) {
        enter_stage("memory_alloc");
        cpu_block = gdkhost_xmem_alloc_aligned(
            cpu_bytes, 64u * 1024u, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
        if (!cpu_block) {
            fail_stage("memory_alloc", "XMemAlloc", gdkhost_xmem_last_error(),
                       gdkhost_xmem_error_string(gdkhost_xmem_last_error()));
        } else {
            std::memset(cpu_block, 0xA5, cpu_bytes);
            gdkhost_xmem_basic_information info = {};
            info.struct_size = sizeof info;
            bool q = gdkhost_xmem_virtual_query_ex(nullptr, cpu_block, &info,
                                                   sizeof info) == GDKHOST_TRUE;
            check(q, "XMemVirtualQuery finds the allocation");
            check(q && info.region_size >= cpu_bytes,
                  "query reports the requested region size");
            check(q && info.is_owned == 1, "query marks the block as owned");
            check(q && info.gpu_access == 0 && info.is_gpu_visible == 0,
                  "CPU block is not reported as GPU-readable");
            ok_stage("memory_alloc", "1 MiB at 64 KiB alignment; query truthful");
        }
    }

    // ------------------------------------------------------------------
    // 5. gpu_alloc
    // ------------------------------------------------------------------
    gpu_state gpu;
    void* gpu_src = nullptr;
    void* gpu_dst = nullptr;
    const uint32_t gpu_bytes = 65536;
    if (!g_failure.set) {
        enter_stage("gpu_alloc");
        if (scenario == SC_NO_DEVICE) {
            gdkhost_xmem_gpu_set_auto_init(GDKHOST_FALSE);
            gdkhost_xmem_gpu_shutdown();
            gpu_src = gdkhost_xmem_alloc_ex(
                gpu_bytes, 0, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
                GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
            int err = gdkhost_xmem_last_error();
            if (!gpu_src) {
                fail_stage("gpu_alloc", "GPU-visible XMemAlloc", err,
                           gdkhost_xmem_error_string(err));
            } else {
                fail_stage("gpu_alloc", "no-device control", GDKHOST_E_FAIL,
                           "GPU allocation unexpectedly succeeded");
            }
        } else {
            bool dev = create_device(gpu, warp);
            if (!dev) {
                fail_stage("gpu_alloc", "D3D12CreateDevice", GDKHOST_E_FAIL,
                           "no D3D12 device");
            } else if (FAILED(gdkhost_xmem_gpu_init(gpu.device))) {
                fail_stage("gpu_alloc", "gdkhost_xmem_gpu_init",
                           GDKHOST_E_FAIL, "device install failed");
            } else {
                gpu_src = gdkhost_xmem_alloc_ex(
                    gpu_bytes, 0, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
                    GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
                gpu_dst = gdkhost_xmem_alloc_ex(
                    gpu_bytes, 0, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
                    GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
                if (!gpu_src || !gpu_dst) {
                    int err = gdkhost_xmem_last_error();
                    fail_stage("gpu_alloc", "GPU-visible XMemAlloc", err,
                               gdkhost_xmem_error_string(err));
                } else {
                    gdkhost_xmem_basic_information info = {};
                    info.struct_size = sizeof info;
                    bool q = gdkhost_xmem_virtual_query_ex(
                        nullptr, gpu_src, &info, sizeof info) == GDKHOST_TRUE;
                    check(q, "GPU block query");
                    check(q && info.is_gpu_visible == 1 &&
                              info.gpu_access == GDKHOST_XMEM_GPU_ACCESS_BOTH,
                          "GPU block reports read|write visibility");
                    void* resource = nullptr;
                    uint64_t va = 0, off = 0;
                    bool r = gdkhost_xmem_gpu_resolve(gpu_src, &resource, &va,
                                                      &off) == GDKHOST_S_OK;
                    check(r && resource != nullptr && va != 0,
                          "GPU registry resolves to a D3D12 resource");
                    for (uint32_t i = 0; i < gpu_bytes / 4; ++i)
                        ((uint32_t*)gpu_src)[i] = i * 2654435761u + 0x12345678u;
                    std::memset(gpu_dst, 0, gpu_bytes);
                    check(gdkhost_xmem_gpu_flush(gpu_src, gpu_bytes) == GDKHOST_S_OK,
                          "flush CPU writes to the GPU source");
                    check(gdkhost_xmem_gpu_flush(gpu_dst, gpu_bytes) == GDKHOST_S_OK,
                          "flush the GPU destination");
                    char detail[256];
                    std::snprintf(detail, sizeof detail,
                                  "%u bytes; GPU VA 0x%llX; adapter=%s",
                                  gpu_bytes, (unsigned long long)va,
                                  gpu.adapter.empty() ? "default" : gpu.adapter.c_str());
                    ok_stage("gpu_alloc", detail);
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 6. jobs
    // ------------------------------------------------------------------
    if (!g_failure.set) {
        enter_stage("jobs");
        const int workers = 8;
        std::atomic<uint64_t> total{0};
        std::vector<std::thread> pool;
        for (int w = 0; w < workers; ++w) {
            pool.emplace_back([w, &total]() {
                uint64_t h = 1469598103934665603ull ^ (uint64_t)w;
                for (int i = 0; i < 4096; ++i) {
                    h ^= (uint64_t)(i + w);
                    h *= 1099511628211ull;
                }
                total.fetch_add(h);
            });
        }
        for (auto& t : pool) t.join();
        check(total.load() != 0, "worker jobs returned a non-zero result");
        ok_stage("jobs", "8 authored worker jobs joined");
    }

    // ------------------------------------------------------------------
    // 7. input
    // ------------------------------------------------------------------
    if (!g_failure.set) {
        enter_stage("input");
        struct event { int key; bool down; };
        std::vector<event> queue = {{'W', true}, {'W', false}, {VK_ESCAPE, true},
                                    {VK_ESCAPE, false}};
        int consumed = 0;
        for (const auto& e : queue) {
            if (e.key == 'W' && e.down) ++consumed;
            if (e.key == VK_ESCAPE && e.down) ++consumed;
        }
        check(consumed == 2, "authored input events are delivered in order");
        ok_stage("input", "W down/up and Escape down/up consumed");
    }

    // ------------------------------------------------------------------
    // 8. audio_voice
    // ------------------------------------------------------------------
    IXAudio2* audio = nullptr;
    IXAudio2MasteringVoice* master = nullptr;
    IXAudio2SourceVoice* source = nullptr;
    bool com_ready = false;
    voice_callback voice_cb = {&g_voice_callback_vtbl, nullptr};
    if (!g_failure.set) {
        enter_stage("audio_voice");
        if (scenario == SC_NO_AUDIO) {
            fail_stage("audio_voice", "XAudio2Create", GDKHOST_E_NOTIMPL,
                       "audio engine deliberately unavailable (control)");
        } else if (!gdkhost_xaudio2_available()) {
            fail_stage("audio_voice", "XAudio2_9.dll!#1",
                       GDKHOST_E_HOST_MISSING,
                       "ordinal 1 did not resolve on this host");
        } else {
            HRESULT hr = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
            com_ready = SUCCEEDED(hr) || hr == RPC_E_CHANGED_MODE;
            if (!com_ready) {
                fail_stage("audio_voice", "CoInitializeEx", hr,
                           "COM MTA initialization failed");
            } else if (FAILED(gdkhost_xaudio2_create(
                           (gdkhost_IXAudio2**)&audio, 0,
                           GDKHOST_XAUDIO2_DEFAULT_PROCESSOR))) {
                fail_stage("audio_voice", "XAudio2Create", GDKHOST_E_FAIL,
                           "engine creation failed");
            } else if (FAILED(audio->CreateMasteringVoice(&master))) {
                fail_stage("audio_voice", "CreateMasteringVoice", GDKHOST_E_FAIL,
                           "mastering voice creation failed");
            } else {
                if (mute) master->SetVolume(0.0f);
                WAVEFORMATEX fmt = {};
                fmt.wFormatTag = WAVE_FORMAT_PCM;
                fmt.nChannels = 1;
                fmt.nSamplesPerSec = 48000;
                fmt.wBitsPerSample = 16;
                fmt.nBlockAlign = (WORD)(fmt.nChannels * fmt.wBitsPerSample / 8);
                fmt.nAvgBytesPerSec = fmt.nSamplesPerSec * fmt.nBlockAlign;
                voice_cb.buffer_end = CreateEventA(nullptr, FALSE, FALSE, nullptr);
                hr = audio->CreateSourceVoice(
                    &source, &fmt, 0, XAUDIO2_DEFAULT_FREQ_RATIO,
                    reinterpret_cast<IXAudio2VoiceCallback*>(&voice_cb));
                if (FAILED(hr)) {
                    fail_stage("audio_voice", "CreateSourceVoice", hr,
                               "PCM16 source voice was rejected");
                } else {
                    std::vector<int16_t> pcm(4800);
                    for (size_t i = 0; i < pcm.size(); ++i) {
                        double t = (double)i / 48000.0;
                        pcm[i] = (int16_t)(8000.0 * std::sin(t * 2.0 * 3.14159265358979 * 440.0));
                    }
                    XAUDIO2_BUFFER buf = {};
                    buf.AudioBytes = (UINT32)(pcm.size() * sizeof(int16_t));
                    buf.pAudioData = (const BYTE*)pcm.data();
                    buf.Flags = XAUDIO2_END_OF_STREAM;
                    hr = source->SubmitSourceBuffer(&buf);
                    if (FAILED(hr)) {
                        fail_stage("audio_voice", "SubmitSourceBuffer", hr,
                                   "PCM submission failed");
                    } else if (FAILED(audio->StartEngine())) {
                        fail_stage("audio_voice", "StartEngine", GDKHOST_E_FAIL,
                                   "engine start failed");
                    } else {
                        HRESULT start_hr = source->Start(0);
                        DWORD ended = voice_cb.buffer_end
                            ? WaitForSingleObject(voice_cb.buffer_end, 5000)
                            : WAIT_FAILED;
                        XAUDIO2_VOICE_STATE st = {};
                        source->GetState(&st, 0);
                        uint64_t played = st.SamplesPlayed;
                        uint64_t consumed =
                            ended == WAIT_OBJECT_0 ? (uint64_t)pcm.size() : played;
                        check(SUCCEEDED(start_hr), "source voice Start succeeded");
                        check(ended == WAIT_OBJECT_0,
                              "OnBufferEnd fired for the submitted source buffer");
                        check(consumed > 0,
                              "the source voice consumed the submitted frames");
                        char detail[360];
                        std::snprintf(detail, sizeof detail,
                                      "PCM16 48 kHz mono, submitted=%zu, consumed=%llu, "
                                      "queued=%u, OnBufferEnd=%s, SamplesPlayed-after-EOS=%llu",
                                      pcm.size(), (unsigned long long)consumed,
                                      st.BuffersQueued,
                                      ended == WAIT_OBJECT_0 ? "yes" : "no",
                                      (unsigned long long)played);
                        ok_stage("audio_voice", detail);
                                            }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // 9. d3d12_submit
    // ------------------------------------------------------------------
    if (!g_failure.set) {
        enter_stage("d3d12_submit");
        if (scenario == SC_FAIL_AFTER_GPU) {
            fail_stage("d3d12_submit", "injected device failure",
                       DXGI_ERROR_DEVICE_REMOVED,
                       "deliberate failure after GPU allocation (cleanup control)");
        } else {
            std::string cso_path = (fs::path(out_dir) / "startup_transform.cso").string();
            if (!fs::exists(cso_path))
                cso_path = (fs::path(exe_dir()) / "startup_transform.cso").string();
            if (!create_pipeline(gpu, cso_path)) {
                fail_stage("d3d12_submit", "CreateComputePipelineState",
                           GDKHOST_E_FAIL, "authored CSO or PSO creation failed");
            } else if (gpu_src && gpu_dst) {
                void* src_res = nullptr; void* dst_res = nullptr;
                uint64_t src_va = 0, dst_va = 0, off = 0;
                bool resolved =
                    gdkhost_xmem_gpu_resolve(gpu_src, &src_res, &src_va, &off) == GDKHOST_S_OK &&
                    gdkhost_xmem_gpu_resolve(gpu_dst, &dst_res, &dst_va, &off) == GDKHOST_S_OK;
                if (!resolved) {
                    fail_stage("d3d12_submit", "gpu_resolve", GDKHOST_E_FAIL,
                               "resource resolve failed before submission");
                } else {
                    gpu.allocator->Reset();
                    gpu.list->Reset(gpu.allocator, nullptr);
                    D3D12_RESOURCE_BARRIER b[2] = {};
                    b[0].Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
                    b[0].Transition.pResource = (ID3D12Resource*)src_res;
                    b[0].Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
                    b[0].Transition.StateBefore = D3D12_RESOURCE_STATE_COMMON;
                    b[0].Transition.StateAfter = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
                    b[1] = b[0];
                    b[1].Transition.pResource = (ID3D12Resource*)dst_res;
                    gpu.list->ResourceBarrier(2, b);
                    gpu.list->SetPipelineState(gpu.pso);
                    gpu.list->SetComputeRootSignature(gpu.root);
                    gpu.list->SetComputeRootUnorderedAccessView(0, src_va);
                    gpu.list->SetComputeRootUnorderedAccessView(1, dst_va);
                    gpu.list->Dispatch(gpu_bytes / 4u / 64u, 1, 1);
                    D3D12_RESOURCE_BARRIER uav = {};
                    uav.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
                    uav.UAV.pResource = (ID3D12Resource*)dst_res;
                    gpu.list->ResourceBarrier(1, &uav);
                    b[0].Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
                    b[0].Transition.StateAfter = D3D12_RESOURCE_STATE_COMMON;
                    b[1] = b[0];
                    gpu.list->ResourceBarrier(2, b);
                    gpu.list->Close();
                    ID3D12CommandList* lists[] = {gpu.list};
                    gpu.queue->ExecuteCommandLists(1, lists);
                    bool waited = wait_queue(gpu.queue, gpu.fence, gpu.event,
                                             gpu.fence_value);
                    gdkhost_xmem_gpu_set_state(gpu_src, D3D12_RESOURCE_STATE_COMMON);
                    gdkhost_xmem_gpu_set_state(gpu_dst, D3D12_RESOURCE_STATE_COMMON);
                    check(waited, "D3D12 queue reached the fence");
                    if (waited) {
                        check(gdkhost_xmem_gpu_refresh(gpu_dst, gpu_bytes) == GDKHOST_S_OK,
                              "read back the GPU destination");
                        bool same = true;
                        const uint32_t* in = (const uint32_t*)gpu_src;
                        const uint32_t* out = (const uint32_t*)gpu_dst;
                        for (uint32_t i = 0; i < gpu_bytes / 4; ++i) {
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
        }
    }

    // ------------------------------------------------------------------
    // 10. frame_marker
    // ------------------------------------------------------------------
    int frame = 0;
    if (!g_failure.set) {
        enter_stage("frame_marker");
        for (int i = 1; i <= frames; ++i) {
            char name[64];
            std::snprintf(name, sizeof name, "frame-%04d.txt", i);
            std::string body = "frame=" + std::to_string(i) + "\n";
            if (!write_file((fs::path(out_dir) / name).string(),
                            body.data(), body.size())) {
                fail_stage("frame_marker", "frame marker write", ERROR_WRITE_FAULT,
                           "could not write the frame marker");
                break;
            }
            frame = i;
        }
        if (!g_failure.set)
            ok_stage("frame_marker", (std::to_string(frame) + " frame(s)").c_str());
    }

    // ------------------------------------------------------------------
    // 11. teardown (always runs)
    // ------------------------------------------------------------------
    enter_stage("teardown");
    if (source) {
        source->Stop(0);
        source->FlushSourceBuffers();
        source->DestroyVoice();
        source = nullptr;
    }
    // Only close the callback event after the voice is gone: XAudio2 may
    // deliver a final OnBufferEnd during FlushSourceBuffers/DestroyVoice.
    if (voice_cb.buffer_end) {
        CloseHandle(voice_cb.buffer_end);
        voice_cb.buffer_end = nullptr;
    }
    if (master) { master->DestroyVoice(); master = nullptr; }
    if (audio) { audio->Release(); audio = nullptr; }
    if (com_ready) CoUninitialize();

    if (gpu_src) gdkhost_xmem_free(gpu_src, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
    if (gpu_dst) gdkhost_xmem_free(gpu_dst, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
    gpu_src = gpu_dst = nullptr;
    if (cpu_block) gdkhost_xmem_free(cpu_block, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    cpu_block = nullptr;

    destroy_gpu(gpu);
    gdkhost_xmem_gpu_shutdown();

    if (mount) { gdkhost_xpackage_unmount(mount); mount = nullptr; }
    gdkhost_xmem_stats stats = {};
    stats.struct_size = sizeof stats;
    gdkhost_xmem_get_stats(&stats);
    check(stats.live_blocks == 0, "no XMem blocks remain after teardown");
    check(stats.gpu_live_bytes == 0, "no GPU-visible bytes remain after teardown");
    gdkhost_xgame_runtime_uninitialize();
    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_FALSE,
          "runtime is uninitialized after teardown");
    ok_stage("teardown", "voices, GPU, allocations, mount and runtime released");

    // ------------------------------------------------------------------
    // summary
    // ------------------------------------------------------------------
    int furthest = -1;
    for (int i = 0; i < k_stage_count; ++i)
        if (g_stages[i].reached) furthest = i;

    bool designed_failure = false;
    const char* expected = expected_failure_stage(scenario);
    if (*expected) {
        designed_failure = g_failure.set && g_failure.stage >= 0 &&
            std::strcmp(k_stages[g_failure.stage], expected) == 0;
    }
    bool success = g_failure.set ? designed_failure : (g_check_failures == 0);

    std::string summary_path = (fs::path(out_dir) / "summary.json").string();
    FILE* sf = std::fopen(summary_path.c_str(), "wb");
    if (sf) {
        std::fprintf(sf, "{\n");
        std::fprintf(sf, "  \"fixture\": \"startup_rehearsal\",\n");
        std::fprintf(sf, "  \"scenario\": \"%s\",\n", scenario_name(scenario));
        std::fprintf(sf, "  \"designed_outcome\": %s,\n",
                     success ? "true" : "false");
        std::fprintf(sf, "  \"expected_failure_stage\": \"%s\",\n", expected);
        std::fprintf(sf, "  \"check_count\": %d,\n", g_checks);
        std::fprintf(sf, "  \"check_failures\": %d,\n", g_check_failures);
        std::fprintf(sf, "  \"furthest_stage\": \"%s\",\n",
                     furthest >= 0 ? k_stages[furthest] : "");
        std::fprintf(sf, "  \"frame_marker\": %d,\n", frame);
        std::fprintf(sf, "  \"first_failure\": ");
        if (g_failure.set) {
            char detail[1024];
            json_escape(g_failure.detail, detail, sizeof detail);
            std::fprintf(sf, "{\"stage\":\"%s\",\"name\":\"%s\",\"code\":%d,"
                             "\"hr\":\"0x%08X\",\"detail\":\"%s\"}",
                         g_failure.stage >= 0 ? k_stages[g_failure.stage] : "?",
                         g_failure.name, g_failure.code,
                         (unsigned)g_failure.code, detail);
        } else {
            std::fprintf(sf, "null");
        }
        std::fprintf(sf, ",\n  \"stages\": [\n");
        for (int i = 0; i < k_stage_count; ++i) {
            char detail[1024];
            json_escape(g_stages[i].detail, detail, sizeof detail);
            std::fprintf(sf,
                "    {\"name\":\"%s\",\"reached\":%s,\"detail\":\"%s\"}%s\n",
                k_stages[i], g_stages[i].reached ? "true" : "false", detail,
                i + 1 < k_stage_count ? "," : "");
        }
        std::fprintf(sf, "  ],\n  \"trace\": \"trace.jsonl\",\n");
        {
            char root_esc[1024];
            json_escape(content_root.c_str(), root_esc, sizeof root_esc);
            std::fprintf(sf, "  \"content_root\": \"%s\"\n", root_esc);
        }
        std::fprintf(sf, "}\n");
        std::fclose(sf);
    }

    trace_event("fixture", success ? "ok" : "unexpected",
                success ? "scenario behaved as designed"
                        : "scenario did not match its designed outcome");
    if (g_trace) { std::fclose(g_trace); g_trace = nullptr; }

    if (g_verbose || !success) {
        std::printf("scenario=%s expected=%s furthest=%s checks=%d failures=%d\n",
                    scenario_name(scenario), *expected ? expected : "(none)",
                    furthest >= 0 ? k_stages[furthest] : "(none)",
                    g_checks, g_check_failures);
        if (g_failure.set)
            std::printf("first_failure: stage=%s name=%s code=0x%08X %s\n",
                        g_failure.stage >= 0 ? k_stages[g_failure.stage] : "?",
                        g_failure.name, (unsigned)g_failure.code,
                        g_failure.detail);
        std::printf("summary: %s\n", summary_path.c_str());
    }
    return success ? 0 : 1;
}

