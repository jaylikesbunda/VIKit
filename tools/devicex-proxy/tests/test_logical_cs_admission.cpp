// test_logical_cs_admission.cpp -- do real translated compute shaders create a
// PSO against the binder's unified root signature?
//
//   test_logical_cs_admission <cache-dir> <sha256-list> [--warp] [--limit N]
//
// Each line of <sha256-list> names a cached translated blob (the .dxil file's
// basename without the extension).  For every blob the test creates a compute
// PSO whose root signature is the binder's, on a real device with the debug
// layer enabled, and reports how many were accepted.  A refusal prints the
// debug-layer message, which is how a missing SRV/UAV/CBV range shows up:
//
//   CreateComputePipelineState: Shader UAV descriptor range
//   (BaseShaderRegister=9, ..., RegisterSpace=8) is not fully bound
//
// This is a PSO-creation check.  It says nothing about what the shaders compute
// or about a rendered frame.

#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_6.h>

#include <cstdint>
#include <cstdio>
#include <cstdlib>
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
const GUID kIID_IDXGIFactory4 =
    {0x1bc6ea02, 0xef36, 0x464f, {0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a}};
const GUID kIID_IDXGIFactory6 =
    {0xc1b6694f, 0xff09, 0x44a9, {0xb0, 0x3c, 0x77, 0x90, 0x0a, 0x0a, 0x1d, 0x17}};

template <typename T> void release(T*& p) { if (p) { p->Release(); p = nullptr; } }

std::vector<uint8_t> load_blob(const std::string& path) {
    std::ifstream f(path, std::ios::binary);
    if (!f) return {};
    f.seekg(0, std::ios::end);
    const std::streamoff n = f.tellg();
    if (n <= 0) return {};
    f.seekg(0, std::ios::beg);
    std::vector<uint8_t> out((size_t)n);
    f.read((char*)out.data(), n);
    if (!f) return {};
    return out;
}

ID3D12Device* make_device(bool warp) {
    IDXGIFactory4* factory = nullptr;
    if (FAILED(CreateDXGIFactory1(kIID_IDXGIFactory4, (void**)&factory)) || !factory) return nullptr;
    IDXGIAdapter* adapter = nullptr;
    if (warp) {
        IDXGIFactory6* f6 = nullptr;
        if (SUCCEEDED(factory->QueryInterface(kIID_IDXGIFactory6, (void**)&f6)) && f6) {
            if (FAILED(f6->EnumWarpAdapter(IID_PPV_ARGS(&adapter)))) adapter = nullptr;
            f6->Release();
        }
    } else {
        IDXGIAdapter1* a1 = nullptr;
        if (SUCCEEDED(factory->EnumAdapters1(0, &a1))) adapter = a1;
    }
    release(factory);
    if (!adapter) return nullptr;
    ID3D12Device* device = nullptr;
    HRESULT hr = D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, kIID_ID3D12Device,
                                   (void**)&device);
    release(adapter);
    if (FAILED(hr)) return nullptr;
    return device;
}

/* The last error-severity messages, so a refusal says why. */
std::string last_errors(ID3D12InfoQueue* iq) {
    std::string out;
    if (!iq) return out;
    const UINT64 n = iq->GetNumStoredMessages();
    UINT64 from = n > 6 ? n - 6 : 0;
    for (UINT64 i = from; i < n; i++) {
        SIZE_T size = 0;
        if (FAILED(iq->GetMessage(i, nullptr, &size)) || !size) continue;
        D3D12_MESSAGE* m = (D3D12_MESSAGE*)std::malloc(size);
        if (!m) continue;
        if (SUCCEEDED(iq->GetMessage(i, m, &size)) &&
            m->Severity == D3D12_MESSAGE_SEVERITY_ERROR) {
            if (!out.empty()) out += " | ";
            out += m->pDescription ? m->pDescription : "";
            if (out.size() > 400) { out.resize(400); break; }
        }
        std::free(m);
    }
    iq->ClearStoredMessages();
    return out;
}

} // namespace

int main(int argc, char** argv) {
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    if (argc < 3) {
        std::printf("usage: test_logical_cs_admission <cache-dir> <sha256-list> "
                    "[--warp] [--limit N]\n");
        return 2;
    }
    const std::string cache = argv[1];
    const std::string list = argv[2];
    bool warp = false;
    size_t limit = 0;
    for (int i = 3; i < argc; i++) {
        if (std::strcmp(argv[i], "--warp") == 0) warp = true;
        else if (std::strcmp(argv[i], "--limit") == 0 && i + 1 < argc)
            limit = (size_t)std::strtoul(argv[++i], nullptr, 10);
    }

    ID3D12Debug* debug = nullptr;
    if (FAILED(D3D12GetDebugInterface(kIID_ID3D12Debug, (void**)&debug)) || !debug) {
        std::printf("debug layer unavailable\n");
        return 3;
    }
    debug->EnableDebugLayer();

    ID3D12Device* device = make_device(warp);
    if (!device) {
        std::printf("no device\n");
        release(debug);
        return 3;
    }
    ID3D12InfoQueue* iq = nullptr;
    device->QueryInterface(kIID_ID3D12InfoQueue, (void**)&iq);
    if (iq) {
        iq->SetBreakOnSeverity(D3D12_MESSAGE_SEVERITY_CORRUPTION, FALSE);
        iq->SetBreakOnSeverity(D3D12_MESSAGE_SEVERITY_ERROR, FALSE);
    }

    devicex_logical_desc desc = {};
    desc.struct_size = sizeof(desc);
    desc.version = DEVICEX_LOGICAL_DESC_VERSION;
    desc.va_heap_bytes = 4u * 1024u * 1024u;
    desc.view_flags = DEVICEX_LOGICAL_VIEW_RAW_SPACE7;
    devicex_logical_binder* binder = nullptr;
    if (FAILED(devicex_logical_create(device, &desc, &binder)) || !binder) {
        std::printf("binder create failed\n");
        return 3;
    }

    std::ifstream in(list);
    if (!in) {
        std::printf("cannot read %s\n", list.c_str());
        return 2;
    }

    size_t tested = 0, accepted = 0, skipped = 0;
    std::string line;
    while (std::getline(in, line)) {
        while (!line.empty() && (line.back() == '\r' || line.back() == ' ')) line.pop_back();
        if (line.empty() || line[0] == '#') continue;
        if (limit && tested >= limit) break;
        std::vector<uint8_t> code = load_blob(cache + "/" + line + ".dxil");
        if (code.empty()) { skipped++; continue; }
        tested++;
        D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
        pd.pRootSignature = (ID3D12RootSignature*)devicex_logical_root_signature(binder);
        pd.CS.pShaderBytecode = code.data();
        pd.CS.BytecodeLength = code.size();
        ID3D12PipelineState* pso = nullptr;
        HRESULT hr = device->CreateComputePipelineState(&pd, IID_PPV_ARGS(&pso));
        if (SUCCEEDED(hr) && pso) {
            accepted++;
        } else {
            const std::string why = last_errors(iq);
            std::printf("REFUSED %s (%zu bytes) hr=0x%08lx\n  %s\n", line.c_str(), code.size(),
                        (unsigned long)hr, why.empty() ? "(no debug message)" : why.c_str());
        }
        release(pso);
        if (iq) iq->ClearStoredMessages();
    }

    std::printf("\nCS admission: %zu/%zu accepted (%zu blob(s) missing)\n", accepted, tested,
                skipped);
    release(iq);
    devicex_logical_destroy(binder);
    release(device);
    release(debug);
    return tested && accepted == tested ? 0 : 1;
}
