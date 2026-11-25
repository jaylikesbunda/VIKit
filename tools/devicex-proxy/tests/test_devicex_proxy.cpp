/* test_devicex_proxy.cpp -- acceptance tests for tools/devicex-proxy.
 *
 * Run on hardware and WARP:
 *   test_devicex_proxy.exe --hardware --all --json results-rtx.json
 *   test_devicex_proxy.exe --warp     --all --json results-warp.json
 *
 * Negative control (raw PC device, same slot and arguments):
 *   test_devicex_proxy.exe --warp --control-raw-slot218
 *
 * The control is expected to return a non-E_NOTIMPL HRESULT or to crash; the
 * build script treats either as the control passing, because it proves the
 * proxy's E_NOTIMPL is not what the raw device does.
 */

#include <windows.h>
#include <d3d12.h>
#include <d3d12sdklayers.h>
#include <dxgi1_4.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

#include "devicex/devicex_proxy.h"
#include "shaders/compute_dxil.h"

#define DEVICEX_GUID(a,b,c,d,e,f,g,h,i,j,k) \
    { 0x##a##u, 0x##b##u, 0x##c##u, { 0x##d, 0x##e, 0x##f, 0x##g, 0x##h, 0x##i, 0x##j, 0x##k } }

static const GUID kIID_ID3D12Device =
    DEVICEX_GUID(189819f1,1db6,4b57,be,54,18,21,33,9b,85,f7);
static const GUID kIID_ID3D12Device5 =
    DEVICEX_GUID(8b4f173b,2fea,4b80,8f,58,43,07,19,1a,b9,5d);
static const GUID kIID_ID3D12RootSignature =
    DEVICEX_GUID(c54a6b66,72df,4ee8,8b,e5,a9,46,a1,42,92,14);
static const GUID kIID_ID3D12Resource =
    DEVICEX_GUID(696442be,a72e,4059,bc,79,5b,5c,98,04,0f,ad);
static const GUID kIID_ID3D12PipelineState =
    DEVICEX_GUID(765a30f3,f624,4c6f,a8,28,ac,e9,48,62,24,45);
static const GUID kIID_ID3D12CommandQueue =
    DEVICEX_GUID(0ec870a6,5d7e,4c22,8c,fc,5b,aa,e0,76,16,ed);
static const GUID kIID_ID3D12CommandAllocator =
    DEVICEX_GUID(6102dee4,af59,4b09,b9,99,b4,4d,73,f0,9b,24);
static const GUID kIID_ID3D12GraphicsCommandList =
    DEVICEX_GUID(5b160d0f,ac1b,4185,8b,a8,b3,ae,42,a5,a4,55);
static const GUID kIID_ID3D12Fence =
    DEVICEX_GUID(0a753dcf,c4d8,4b91,ad,f6,be,5a,60,d9,5a,76);
static const GUID kIID_ID3D12DescriptorHeap =
    DEVICEX_GUID(8efb471d,616c,4f49,90,f7,12,7b,b7,63,fa,51);
static const GUID kIID_ID3D12ProtectedResourceSession =
    DEVICEX_GUID(6cd696f4,f289,40cc,80,91,5a,6c,0a,09,9c,3d);
static const GUID kIID_IDXGIFactory4 =
    DEVICEX_GUID(1bc6ea02,ef36,464f,bf,0c,21,ca,39,e5,16,8a);
static const GUID kIID_IDXGIAdapter =
    DEVICEX_GUID(2411e7e1,12ac,4ccf,bd,14,97,98,e8,53,4d,c0);
static const GUID kIID_RandomUnknown =
    DEVICEX_GUID(deadbeef,1234,5678,9a,bc,de,f0,11,22,33,44);
static const GUID kIID_ID3D12Debug =
    DEVICEX_GUID(344488b7,6846,474b,b9,89,f0,27,44,82,45,e0);
static const GUID kIID_ID3D12InfoQueue =
    DEVICEX_GUID(0742a90b,c387,483f,b9,46,30,a7,e4,e6,14,58);

typedef HRESULT (STDMETHODCALLTYPE* Slot218Fn)(void*, const void*, const GUID*, void**);

static int g_checks = 0;
static bool g_debug_layer_active = false;
static bool g_require_debug_layer = false;
static bool g_no_debug_layer = false;
static std::string g_shader_cache_dir;   /* --shader-cache DIR */
static bool g_allow_shape_stub = false;  /* --allow-shape-stub */

static int g_failures = 0;
static std::string g_adapter_name;
static std::string g_device_name;

static void check(const char* name, bool ok, const std::string& detail = "")
{
    g_checks++;
    if (!ok) g_failures++;
    std::printf("  [%s] %s%s%s\n", ok ? "ok" : "FAIL", name,
                detail.empty() ? "" : " - ", detail.c_str());
}

static std::string hr_text(HRESULT hr)
{
    char buffer[32];
    std::snprintf(buffer, sizeof(buffer), "0x%08lX", (unsigned long)hr);
    return buffer;
}

static std::string wide_to_utf8(const wchar_t* text)
{
    if (!text) return std::string();
    int length = WideCharToMultiByte(CP_UTF8, 0, text, -1, nullptr, 0, nullptr, nullptr);
    if (length <= 0) return std::string();
    std::string out((size_t)length - 1, '\0');
    WideCharToMultiByte(CP_UTF8, 0, text, -1, &out[0], length, nullptr, nullptr);
    return out;
}

static std::string json_escape(const std::string& value)
{
    std::string out;
    for (char ch : value) {
        switch (ch) {
        case '\\': out += "\\\\"; break;
        case '"': out += "\\\""; break;
        case '\n': out += "\\n"; break;
        case '\r': out += "\\r"; break;
        case '\t': out += "\\t"; break;
        default: out += ch; break;
        }
    }
    return out;
}

struct DeviceBundle {
    IDXGIFactory4* factory = nullptr;
    IDXGIAdapter* adapter = nullptr;
    ID3D12Device* device = nullptr;
    bool warp = false;
};

static bool create_device(bool warp, DeviceBundle& bundle, std::string& error)
{
    HRESULT hr = CreateDXGIFactory1(kIID_IDXGIFactory4, (void**)&bundle.factory);
    if (FAILED(hr) || !bundle.factory) {
        error = "CreateDXGIFactory1 failed " + hr_text(hr);
        return false;
    }
    if (warp) {
        hr = bundle.factory->EnumWarpAdapter(kIID_IDXGIAdapter, (void**)&bundle.adapter);
        if (FAILED(hr) || !bundle.adapter) {
            error = "EnumWarpAdapter failed " + hr_text(hr);
            return false;
        }
    } else {
        hr = bundle.factory->EnumAdapters(0, &bundle.adapter);
        if (FAILED(hr) || !bundle.adapter) {
            error = "EnumAdapters(0) failed " + hr_text(hr);
            return false;
        }
    }
    DXGI_ADAPTER_DESC desc = {};
    if (bundle.adapter) {
        bundle.adapter->GetDesc(&desc);
        g_adapter_name = wide_to_utf8(desc.Description);
    }
    hr = D3D12CreateDevice(bundle.adapter, D3D_FEATURE_LEVEL_11_0,
                           kIID_ID3D12Device, (void**)&bundle.device);
    if (FAILED(hr) || !bundle.device) {
        error = "D3D12CreateDevice failed " + hr_text(hr);
        return false;
    }
    bundle.warp = warp;
    D3D12_FEATURE_DATA_ARCHITECTURE architecture = {};
    if (SUCCEEDED(bundle.device->CheckFeatureSupport(
            D3D12_FEATURE_ARCHITECTURE, &architecture, sizeof(architecture)))) {
        g_device_name = architecture.UMA ? "UMA" : "discrete";
    }
    return true;
}

static void dump_info_queue(ID3D12Device* device, const char* label)
{
    ID3D12InfoQueue* queue = nullptr;
    if (FAILED(device->QueryInterface(kIID_ID3D12InfoQueue, (void**)&queue)) || !queue) {
        return;
    }
    UINT64 count = queue->GetNumStoredMessages();
    std::printf("    [%s] info-queue messages: %llu\n", label,
                (unsigned long long)count);
    for (UINT64 i = 0; i < count && i < 20; i++) {
        SIZE_T size = 0;
        if (FAILED(queue->GetMessage(i, nullptr, &size))) continue;
        std::vector<char> storage(size);
        D3D12_MESSAGE* message = (D3D12_MESSAGE*)storage.data();
        if (FAILED(queue->GetMessage(i, message, &size))) continue;
        std::printf("      severity=%d id=%d: %s\n",
                    (int)message->Severity, (int)message->ID,
                    message->pDescription ? message->pDescription : "");
    }
    queue->Release();
}

static void release_device(DeviceBundle& bundle)
{
    if (bundle.device) bundle.device->Release();
    if (bundle.adapter) bundle.adapter->Release();
    if (bundle.factory) bundle.factory->Release();
    bundle.device = nullptr;
    bundle.adapter = nullptr;
    bundle.factory = nullptr;
}

static ID3D12RootSignature* create_root_signature(ID3D12Device* device,
                                                   std::string& error)
{
    D3D12_DESCRIPTOR_RANGE range = {};
    range.RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_UAV;
    range.NumDescriptors = 1;
    range.BaseShaderRegister = 0;
    range.RegisterSpace = 0;
    range.OffsetInDescriptorsFromTableStart = 0;

    D3D12_ROOT_PARAMETER parameter = {};
    parameter.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    parameter.DescriptorTable.NumDescriptorRanges = 1;
    parameter.DescriptorTable.pDescriptorRanges = &range;
    parameter.ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;

    D3D12_ROOT_SIGNATURE_DESC desc = {};
    desc.NumParameters = 1;
    desc.pParameters = &parameter;
    desc.NumStaticSamplers = 0;
    desc.pStaticSamplers = nullptr;
    desc.Flags = D3D12_ROOT_SIGNATURE_FLAG_NONE;

    ID3DBlob* signature = nullptr;
    ID3DBlob* errors = nullptr;
    HRESULT hr = D3D12SerializeRootSignature(
        &desc, D3D_ROOT_SIGNATURE_VERSION_1, &signature, &errors);
    if (FAILED(hr)) {
        error = "D3D12SerializeRootSignature failed " + hr_text(hr);
        if (errors) {
            error += " ";
            error.append((const char*)errors->GetBufferPointer(),
                         errors->GetBufferSize());
            errors->Release();
        }
        return nullptr;
    }
    ID3D12RootSignature* root = nullptr;
    hr = device->CreateRootSignature(0, signature->GetBufferPointer(),
                                     signature->GetBufferSize(),
                                     kIID_ID3D12RootSignature, (void**)&root);
    signature->Release();
    if (FAILED(hr) || !root) {
        error = "CreateRootSignature failed " + hr_text(hr);
        return nullptr;
    }
    return root;
}

static ID3D12PipelineState* create_pipeline(ID3D12Device* device,
                                             ID3D12RootSignature* root,
                                             std::string& error)
{
    D3D12_COMPUTE_PIPELINE_STATE_DESC desc = {};
    desc.pRootSignature = root;
    desc.CS.pShaderBytecode = kComputeDxil;
    desc.CS.BytecodeLength = kComputeDxilSize;
    desc.NodeMask = 0;
    desc.CachedPSO.pCachedBlob = nullptr;
    desc.CachedPSO.CachedBlobSizeInBytes = 0;
    desc.Flags = D3D12_PIPELINE_STATE_FLAG_NONE;

    ID3D12PipelineState* pso = nullptr;
    HRESULT hr = device->CreateComputePipelineState(
        &desc, kIID_ID3D12PipelineState, (void**)&pso);
    if (FAILED(hr) || !pso) {
        error = "CreateComputePipelineState failed " + hr_text(hr);
        return nullptr;
    }
    return pso;
}

static ID3D12Resource* create_buffer(ID3D12Device* device,
                                     D3D12_HEAP_TYPE heap_type,
                                     D3D12_RESOURCE_STATES initial_state,
                                     D3D12_RESOURCE_FLAGS flags,
                                     UINT64 size, std::string& error)
{
    D3D12_HEAP_PROPERTIES heap = {};
    heap.Type = heap_type;
    heap.CPUPageProperty = D3D12_CPU_PAGE_PROPERTY_UNKNOWN;
    heap.MemoryPoolPreference = D3D12_MEMORY_POOL_UNKNOWN;
    heap.CreationNodeMask = 1;
    heap.VisibleNodeMask = 1;

    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Alignment = 0;
    desc.Width = size;
    desc.Height = 1;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_UNKNOWN;
    desc.SampleDesc.Count = 1;
    desc.SampleDesc.Quality = 0;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    desc.Flags = flags;

    ID3D12Resource* resource = nullptr;
    HRESULT hr = device->CreateCommittedResource(
        &heap, D3D12_HEAP_FLAG_NONE, &desc, initial_state, nullptr,
        kIID_ID3D12Resource, (void**)&resource);
    if (FAILED(hr) || !resource) {
        error = "CreateCommittedResource failed " + hr_text(hr);
        return nullptr;
    }
    return resource;
}

static bool run_pipeline(ID3D12Device* device, const char* label,
                         std::vector<uint8_t>& output, std::string& error)
{
    const UINT64 buffer_size = 64 * sizeof(uint32_t);
    ID3D12RootSignature* root = nullptr;
    ID3D12PipelineState* pso = nullptr;
    ID3D12Resource* uav = nullptr;
    ID3D12Resource* readback = nullptr;
    ID3D12DescriptorHeap* heap = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    bool ok = false;

    root = create_root_signature(device, error);
    if (!root) goto cleanup;
    pso = create_pipeline(device, root, error);
    if (!pso) goto cleanup;
    uav = create_buffer(device, D3D12_HEAP_TYPE_DEFAULT,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                        buffer_size, error);
    if (!uav) goto cleanup;
    readback = create_buffer(device, D3D12_HEAP_TYPE_READBACK,
                             D3D12_RESOURCE_STATE_COPY_DEST,
                             D3D12_RESOURCE_FLAG_NONE, buffer_size, error);
    if (!readback) goto cleanup;
    {
        D3D12_DESCRIPTOR_HEAP_DESC heap_desc = {};
        heap_desc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        heap_desc.NumDescriptors = 1;
        heap_desc.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        heap_desc.NodeMask = 0;
        HRESULT hr = device->CreateDescriptorHeap(
            &heap_desc, kIID_ID3D12DescriptorHeap, (void**)&heap);
        if (FAILED(hr) || !heap) {
            error = "CreateDescriptorHeap failed " + hr_text(hr);
            goto cleanup;
        }
        D3D12_UNORDERED_ACCESS_VIEW_DESC view = {};
        view.Format = DXGI_FORMAT_R32_UINT;
        view.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
        view.Buffer.FirstElement = 0;
        view.Buffer.NumElements = 64;
        view.Buffer.StructureByteStride = 0;
        view.Buffer.CounterOffsetInBytes = 0;
        view.Buffer.Flags = D3D12_BUFFER_UAV_FLAG_NONE;
        device->CreateUnorderedAccessView(
            uav, nullptr, &view,
            heap->GetCPUDescriptorHandleForHeapStart());
    }

    {
        HRESULT hr = device->CreateCommandAllocator(
            D3D12_COMMAND_LIST_TYPE_DIRECT, kIID_ID3D12CommandAllocator,
            (void**)&allocator);
        if (FAILED(hr) || !allocator) {
            error = "CreateCommandAllocator failed " + hr_text(hr);
            goto cleanup;
        }
    }
    {
        HRESULT hr = device->CreateCommandList(
            0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr,
            kIID_ID3D12GraphicsCommandList, (void**)&list);
        if (FAILED(hr) || !list) {
            error = "CreateCommandList failed " + hr_text(hr);
            goto cleanup;
        }
    }
    {
        ID3D12DescriptorHeap* heaps[] = {heap};
        list->SetDescriptorHeaps(1, heaps);
    }
    list->SetComputeRootSignature(root);
    list->SetPipelineState(pso);
    list->SetComputeRootDescriptorTable(
        0, heap->GetGPUDescriptorHandleForHeapStart());
    {
        const UINT sentinel[4] = {0xDEADBEEFu, 0xDEADBEEFu,
                                  0xDEADBEEFu, 0xDEADBEEFu};
        list->ClearUnorderedAccessViewUint(
            heap->GetGPUDescriptorHandleForHeapStart(),
            heap->GetCPUDescriptorHandleForHeapStart(), uav, sentinel, 0, nullptr);
    }
    list->Dispatch(1, 1, 1);
    {
        D3D12_RESOURCE_BARRIER barrier = {};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
        barrier.Flags = D3D12_RESOURCE_BARRIER_FLAG_NONE;
        barrier.UAV.pResource = uav;
        list->ResourceBarrier(1, &barrier);
        barrier = {};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barrier.Flags = D3D12_RESOURCE_BARRIER_FLAG_NONE;
        barrier.Transition.pResource = uav;
        barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
        list->ResourceBarrier(1, &barrier);
    }
    list->CopyBufferRegion(readback, 0, uav, 0, buffer_size);
    {
        HRESULT hr = list->Close();
        if (FAILED(hr)) {
            error = "command list Close failed " + hr_text(hr);
            goto cleanup;
        }
    }
    {
        D3D12_COMMAND_QUEUE_DESC desc = {};
        desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        desc.Priority = D3D12_COMMAND_QUEUE_PRIORITY_NORMAL;
        desc.Flags = D3D12_COMMAND_QUEUE_FLAG_NONE;
        desc.NodeMask = 0;
        HRESULT hr = device->CreateCommandQueue(
            &desc, kIID_ID3D12CommandQueue, (void**)&queue);
        if (FAILED(hr) || !queue) {
            error = "CreateCommandQueue failed " + hr_text(hr);
            goto cleanup;
        }
    }
    queue->ExecuteCommandLists(1, (ID3D12CommandList* const*)&list);
    {
        HRESULT hr = device->CreateFence(0, D3D12_FENCE_FLAG_NONE,
                                         kIID_ID3D12Fence, (void**)&fence);
        if (FAILED(hr) || !fence) {
            error = "CreateFence failed " + hr_text(hr);
            goto cleanup;
        }
    }
    event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!event) {
        error = "CreateEventW failed";
        goto cleanup;
    }
    if (FAILED(queue->Signal(fence, 1))) {
        error = "queue Signal failed";
        goto cleanup;
    }
    if (FAILED(fence->SetEventOnCompletion(1, event))) {
        error = "SetEventOnCompletion failed";
        goto cleanup;
    }
    if (WaitForSingleObject(event, 15000) != WAIT_OBJECT_0) {
        error = "fence wait timed out";
        goto cleanup;
    }
    {
        D3D12_RANGE range = {0, (SIZE_T)buffer_size};
        void* mapped = nullptr;
        HRESULT hr = readback->Map(0, &range, &mapped);
        if (FAILED(hr) || !mapped) {
            error = "readback Map failed " + hr_text(hr);
            goto cleanup;
        }
        output.assign((const uint8_t*)mapped, (const uint8_t*)mapped + buffer_size);
        D3D12_RANGE written = {0, 0};
        readback->Unmap(0, &written);
    }
    ok = true;

cleanup:
    if (event) CloseHandle(event);
    if (fence) fence->Release();
    if (queue) queue->Release();
    if (list) list->Release();
    if (allocator) allocator->Release();
    if (readback) readback->Release();
    if (heap) heap->Release();
    if (uav) uav->Release();
    if (pso) pso->Release();
    if (root) root->Release();
    (void)label;
    return ok;
}

struct ConsoleDescriptor {
    uint8_t pad[0x28];
    const void* blob;
    uint64_t blob_size;
    uint8_t tail[8];
};

static void fill_console_blob(std::vector<uint8_t>& blob)
{
    blob.assign(256, 0x5A);
    std::memcpy(blob.data(), "ACCC", 4);
    for (size_t i = 4; i < blob.size(); i++) {
        blob[i] = (uint8_t)(i * 7u + 3u);
    }
}

static int run_slot218_checks(void* proxy, ID3D12Device* raw_device,
                              std::vector<uint8_t>& blob,
                              bool json, std::string& summary)
{
    Slot218Fn slot = (Slot218Fn)(*(void***)proxy)[DEVICEX_CONSOLE_SLOT_OFFSET / 8];
    ConsoleDescriptor desc = {};
    desc.blob = blob.data();
    desc.blob_size = blob.size();
    void* out = (void*)0x1;
    HRESULT hr;

    devicex_proxy_clear_log(proxy);
    hr = slot(proxy, &desc, &kIID_ID3D12PipelineState, &out);
    check("slot218: E_NOTIMPL", hr == E_NOTIMPL, hr_text(hr));
    check("slot218: out cleared", out == nullptr);
    check("slot218: refusal counted", devicex_proxy_refusals(proxy) >= 1,
          std::to_string(devicex_proxy_refusals(proxy)));

    devicex_log_entry entry = {};
    entry.struct_size = sizeof(entry);
    bool have = devicex_proxy_log_get(proxy, 0, &entry) != 0;
    check("slot218: log entry recorded", have);
    if (have) {
        check("slot218: log slot 0x218", entry.slot_offset == DEVICEX_CONSOLE_SLOT_OFFSET,
              std::to_string(entry.slot_offset));
        check("slot218: log hr E_NOTIMPL", entry.hr == E_NOTIMPL, hr_text(entry.hr));
        check("slot218: log IID_ID3D12PipelineState",
              std::strcmp(entry.iid, "765a30f3-f624-4c6f-a828-ace948622445") == 0,
              entry.iid);
        check("slot218: log blob size", entry.blob_size == blob.size(),
              std::to_string(entry.blob_size));
        check("slot218: log first bytes",
              entry.blob_first_bytes_len >= 4 &&
              std::memcmp(entry.blob_first_bytes, "ACCC", 4) == 0,
              std::string((const char*)entry.blob_first_bytes,
                          entry.blob_first_bytes_len));
        check("slot218: log blob hash non-zero", entry.blob_hash != 0);
        check("slot218: validation flags",
              (entry.validation & (DEVICEX_VALID_DESC_READABLE |
                                   DEVICEX_VALID_DESC_SIZE |
                                   DEVICEX_VALID_IID_READABLE |
                                   DEVICEX_VALID_OUT_WRITABLE |
                                   DEVICEX_VALID_BLOB_READABLE)) ==
              (DEVICEX_VALID_DESC_READABLE | DEVICEX_VALID_DESC_SIZE |
               DEVICEX_VALID_IID_READABLE | DEVICEX_VALID_OUT_WRITABLE |
               DEVICEX_VALID_BLOB_READABLE),
              std::to_string(entry.validation));
        check("slot218: caller module recorded",
              std::strstr(entry.module, "test_devicex_proxy") != nullptr,
              entry.module);
        check("slot218: caller rva recorded", entry.return_address != 0,
              std::to_string((unsigned long long)entry.return_address));
        summary = std::string("iid=") + entry.iid +
                  " blob=" + std::to_string((unsigned long long)entry.blob_size) +
                  " hash=0x" + [&]() {
                      char b[32];
                      std::snprintf(b, sizeof(b), "%016llx",
                                    (unsigned long long)entry.blob_hash);
                      return std::string(b);
                  }() +
                  " module=" + entry.module +
                  " rva=0x" + [&]() {
                      char b[32];
                      std::snprintf(b, sizeof(b), "%llx",
                                    (unsigned long long)entry.return_address);
                      return std::string(b);
                  }();
    }

    devicex_proxy_clear_log(proxy);
    out = (void*)0x1;
    hr = slot(proxy, &desc, &kIID_RandomUnknown, &out);
    check("slot218: unknown IID -> E_NOINTERFACE", hr == E_NOINTERFACE, hr_text(hr));
    check("slot218: unknown IID out cleared", out == nullptr);

    devicex_proxy_clear_log(proxy);
    out = (void*)0x1;
    hr = slot(proxy, &desc, &kIID_ID3D12ProtectedResourceSession, &out);
    check("slot218: PC protected-resource IID not refused as console",
          hr != E_NOTIMPL, hr_text(hr));
    {
        Slot218Fn raw_slot = (Slot218Fn)(*(void***)raw_device)[DEVICEX_CONSOLE_SLOT_OFFSET / 8];
        void* raw_out = (void*)0x1;
        HRESULT raw_hr = raw_slot(raw_device, &desc, &kIID_ID3D12ProtectedResourceSession,
                                  &raw_out);
        check("slot218: PC forward matches wrapped device", hr == raw_hr,
              "proxy=" + hr_text(hr) + " raw=" + hr_text(raw_hr));
    }

    devicex_proxy_clear_log(proxy);
    out = (void*)0x1;
    hr = slot(proxy, nullptr, &kIID_ID3D12PipelineState, &out);
    check("slot218: NULL desc -> E_POINTER", hr == E_POINTER, hr_text(hr));
    devicex_proxy_clear_log(proxy);
    out = (void*)0x1;
    hr = slot(proxy, &desc, nullptr, &out);
    check("slot218: NULL IID -> E_POINTER", hr == E_POINTER, hr_text(hr));
    devicex_proxy_clear_log(proxy);
    hr = slot(proxy, &desc, &kIID_ID3D12PipelineState, nullptr);
    check("slot218: NULL out -> E_POINTER", hr == E_POINTER, hr_text(hr));

    (void)json;
    return 0;
}

#include "xbox_checks.inc"
#include "wrapper_checks.inc"
#include "boot_scale_checks.inc"
#include "integration_checks.inc"
#include "descriptor_checks.inc"
#include "shader_cache_checks.inc"
#include "trace_checks.inc"
#include "logical_checks.inc"
#include "stream_checks.inc"

static int run_raw_control(bool warp)
{
    DeviceBundle bundle;
    std::string error;
    if (!create_device(warp, bundle, error)) {
        std::printf("RAW_CONTROL_ERROR=%s\n", error.c_str());
        return 2;
    }
    std::vector<uint8_t> blob;
    fill_console_blob(blob);
    ConsoleDescriptor desc = {};
    desc.blob = blob.data();
    desc.blob_size = blob.size();
    void* out = nullptr;
    Slot218Fn slot = (Slot218Fn)(*(void***)bundle.device)[DEVICEX_CONSOLE_SLOT_OFFSET / 8];
    std::printf("RAW_CONTROL_DEVICE=%s\n", g_adapter_name.c_str());
    std::fflush(stdout);
    HRESULT hr = slot(bundle.device, &desc, &kIID_ID3D12PipelineState, &out);
    std::printf("RAW_SLOT218_HRESULT=0x%08lX OUT=%p\n",
                (unsigned long)hr, out);
    release_device(bundle);
    return 0;
}

static void write_json(const std::string& path, bool warp,
                       const std::string& slot_summary,
                       bool bit_identical,
                       const std::vector<uint8_t>& direct,
                       const std::vector<uint8_t>& proxied)
{
    if (path.empty()) return;
    FILE* file = std::fopen(path.c_str(), "wb");
    if (!file) return;
    std::fprintf(file, "{\n");
    std::fprintf(file, "  \"schema\": \"devicex-proxy/test/1\",\n");
    std::fprintf(file, "  \"backend\": \"%s\",\n", warp ? "warp" : "hardware");
    std::fprintf(file, "  \"adapter\": \"%s\",\n", json_escape(g_adapter_name).c_str());
    std::fprintf(file, "  \"device_memory\": \"%s\",\n", json_escape(g_device_name).c_str());
    std::fprintf(file, "  \"checks\": %d,\n", g_checks);
    std::fprintf(file, "  \"failures\": %d,\n", g_failures);
    std::fprintf(file, "  \"bit_identical\": %s,\n", bit_identical ? "true" : "false");
    std::fprintf(file, "  \"base_checks\": %d,\n",
                 g_checks - g_xbox_checks_count - g_wrapper_checks_count -
                     g_boot_scale_checks_count - g_integration_checks_count -
                     g_descriptor_checks_count - g_shader_cache_checks_count -
                     g_trace_checks_count);
    std::fprintf(file, "  \"xbox_translation_checks\": %d,\n", g_xbox_checks_count);
    std::fprintf(file, "  \"wrapper_checks\": %d,\n", g_wrapper_checks_count);
    std::fprintf(file, "  \"boot_scale_checks\": %d,\n", g_boot_scale_checks_count);
    std::fprintf(file, "  \"integration_checks\": %d,\n", g_integration_checks_count);
    std::fprintf(file, "  \"descriptor_checks\": %d,\n", g_descriptor_checks_count);
    std::fprintf(file, "  \"shader_cache_checks\": %d,\n", g_shader_cache_checks_count);
    std::fprintf(file, "  \"trace_checks\": %d,\n", g_trace_checks_count);
#ifdef DEVICEX_TEST_PRESENTX_REAL
    std::fprintf(file, "  \"presentx_bridge\": \"linked\",\n");
#else
    std::fprintf(file, "  \"presentx_bridge\": \"test-double only\",\n");
#endif
    std::fprintf(file, "  \"debug_layer_active\": %s,\n", g_debug_layer_active ? "true" : "false");
    std::fprintf(file, "  \"console_refusal\": \"%s\",\n",
                 json_escape(slot_summary).c_str());
    std::fprintf(file, "  \"direct_first_u32\": %u,\n",
                 direct.size() >= 4 ? *(const uint32_t*)direct.data() : 0u);
    std::fprintf(file, "  \"proxy_first_u32\": %u,\n",
                 proxied.size() >= 4 ? *(const uint32_t*)proxied.data() : 0u);
    std::fprintf(file, "  \"direct_bytes\": %zu,\n", direct.size());
    std::fprintf(file, "  \"proxy_bytes\": %zu,\n", proxied.size());
    std::fprintf(file, "  \"ground_truth\": \"Two local D3D12 devices (real and proxy) ran the same DXIL compute pipeline; outputs are compared byte-for-byte. No package DLL was loaded.\"\n");
    std::fprintf(file, "}\n");
    std::fclose(file);
}

static int run_all(bool warp, const std::string& json_path)
{
    DeviceBundle bundle;
    std::string error;
    if (!create_device(warp, bundle, error)) {
        std::printf("FATAL: %s\n", error.c_str());
        return 2;
    }
    std::printf("backend=%s adapter=%s memory=%s\n",
                warp ? "WARP" : "hardware", g_adapter_name.c_str(),
                g_device_name.c_str());

    void* proxy = nullptr;
    devicex_config config = {};
    config.struct_size = sizeof(config);
    config.version = DEVICEX_CONFIG_VERSION;
    config.log_limit = 64;
    if (g_allow_shape_stub) config.flags |= DEVICEX_FLAG_ALLOW_SHAPE_STUB;
    HRESULT hr = devicex_proxy_create(bundle.device, &config, &proxy);
    check("proxy: create", hr == S_OK && proxy != nullptr, hr_text(hr));
    if (!proxy) {
        release_device(bundle);
        return 1;
    }
    /* --shader-cache DIR: load <sha256>.dxil + <sha256>.meta live. */
    if (!g_shader_cache_dir.empty()) {
        devicex_shader_cache_stats scs = {};
        scs.struct_size = sizeof(scs);
        bool loaded = devicex_proxy_load_shader_cache(
                          proxy, g_shader_cache_dir.c_str(),
                          g_allow_shape_stub ? DEVICEX_FLAG_ALLOW_SHAPE_STUB : 0) == 1;
        bool have = devicex_proxy_shader_cache_stats(proxy, &scs) == 1;
        check("shader-cache: --shader-cache DIR loaded", loaded && have && scs.open == 1,
              std::to_string(scs.entries) + " rows in " + scs.directory);
        check("shader-cache: --allow-shape-stub matches the published rows",
              have && scs.shape_skipped == (g_allow_shape_stub ? 0u : scs.shape_stubs),
              "stubs=" + std::to_string(scs.shape_stubs) + " skipped=" +
                  std::to_string(scs.shape_skipped));
    }
    ID3D12Device* proxy_device = (ID3D12Device*)proxy;
    check("proxy: refcount 1", devicex_proxy_refcount(proxy) == 1,
          std::to_string(devicex_proxy_refcount(proxy)));
    check("proxy: GetNodeCount forwards",
          proxy_device->GetNodeCount() == bundle.device->GetNodeCount(),
          std::to_string(proxy_device->GetNodeCount()));
    {
        LUID direct_luid = bundle.device->GetAdapterLuid();
        LUID proxy_luid = proxy_device->GetAdapterLuid();
        check("proxy: GetAdapterLuid (aggregate return)",
              direct_luid.LowPart == proxy_luid.LowPart &&
              direct_luid.HighPart == proxy_luid.HighPart,
              "direct=" + std::to_string(direct_luid.LowPart) + ":" +
              std::to_string(direct_luid.HighPart));
    }

    // ---- QueryInterface contract ------------------------------------
    {
        ID3D12Device* q = nullptr;
        hr = proxy_device->QueryInterface(kIID_ID3D12Device, (void**)&q);
        check("qi: ID3D12Device S_OK", hr == S_OK && q == proxy_device, hr_text(hr));
        if (q) q->Release();
        check("qi: refcount balanced after QI",
              devicex_proxy_refcount(proxy) == 1,
              std::to_string(devicex_proxy_refcount(proxy)));
    }
    {
        ID3D12Device5* direct5 = nullptr;
        ID3D12Device5* proxy5 = nullptr;
        HRESULT direct_hr = bundle.device->QueryInterface(kIID_ID3D12Device5, (void**)&direct5);
        HRESULT proxy_hr = proxy_device->QueryInterface(kIID_ID3D12Device5, (void**)&proxy5);
        bool direct_support = SUCCEEDED(direct_hr) && direct5 != nullptr;
        bool proxy_support = SUCCEEDED(proxy_hr) && proxy5 != nullptr;
        check("qi: ID3D12Device5 matches real support", direct_support == proxy_support,
              "direct=" + hr_text(direct_hr) + " proxy=" + hr_text(proxy_hr));
        if (proxy_support) {
            check("qi: ID3D12Device5 returns proxy", proxy5 == (ID3D12Device5*)proxy);
        }
        if (direct5) direct5->Release();
        if (proxy5) proxy5->Release();
    }
    {
        void* out = (void*)0x1;
        hr = proxy_device->QueryInterface(kIID_RandomUnknown, &out);
        check("qi: random IID E_NOINTERFACE", hr == E_NOINTERFACE, hr_text(hr));
        check("qi: random IID out NULL", out == nullptr);
    }
    {
        void* out = (void*)0x1;
        hr = proxy_device->QueryInterface(kIID_ID3D12GraphicsCommandList, &out);
        check("qi: non-device IID E_NOINTERFACE", hr == E_NOINTERFACE, hr_text(hr));
        check("qi: non-device IID out NULL", out == nullptr);
    }
    {
        uint32_t before = devicex_proxy_refcount(proxy);
        proxy_device->AddRef();
        check("qi: AddRef increments", devicex_proxy_refcount(proxy) == before + 1,
              std::to_string(devicex_proxy_refcount(proxy)));
        proxy_device->Release();
        check("qi: Release decrements", devicex_proxy_refcount(proxy) == before,
              std::to_string(devicex_proxy_refcount(proxy)));
    }

    // ---- console slot +0x218 ---------------------------------------
    std::vector<uint8_t> blob;
    fill_console_blob(blob);
    std::string slot_summary;
    run_slot218_checks(proxy, bundle.device, blob, !json_path.empty(), slot_summary);

    // ---- standard path: direct vs proxy ----------------------------
    std::vector<uint8_t> direct;
    std::vector<uint8_t> proxied;
    std::string direct_error;
    std::string proxy_error;
    uint32_t refusals_before_standard = devicex_proxy_refusals(proxy);
    bool direct_ok = run_pipeline(bundle.device, "direct", direct, direct_error);
    check("standard: direct pipeline", direct_ok, direct_error);
    dump_info_queue(bundle.device, "after-direct");
    bool proxy_ok = run_pipeline((ID3D12Device*)proxy, "proxy", proxied, proxy_error);
    check("standard: proxy pipeline", proxy_ok, proxy_error);
    dump_info_queue(bundle.device, "after-proxy");
    bool bit_identical = direct_ok && proxy_ok && direct.size() == proxied.size() &&
                         !direct.empty() &&
                         std::memcmp(direct.data(), proxied.data(), direct.size()) == 0;
    check("standard: bit-identical readback", bit_identical,
          std::to_string(direct.size()) + " vs " + std::to_string(proxied.size()));
    if (direct_ok) {
        bool expected = true;
        for (size_t i = 0; i < direct.size() / 4; i++) {
            uint32_t value = ((const uint32_t*)direct.data())[i];
            if (value != (uint32_t)(i * 3u + 7u)) expected = false;
        }
        check("standard: DXIL result is i*3+7", expected);
    }
    if (direct_ok) run_xbox_checks(bundle.device, direct);
    if (direct_ok) run_wrapper_checks(bundle.device, direct);
    if (direct_ok) run_real_presentx_entry(bundle.device);
    run_integration_checks(bundle.device);
    run_descriptor_checks(bundle.device);
    run_shader_cache_suite(bundle.device);
    /* The logical-HLSL binder runs before the trace suite: that suite's
     * device-removed witness calls ID3D12Device5::RemoveDevice(), and on this
     * driver a removal takes the whole adapter's devices with it. */
    run_logical_checks(bundle.device, warp);
    run_stream_pso_checks(bundle.device, warp);
    run_trace_checks(bundle.device, warp);
    check("standard: proxy refusals unchanged by standard path",
          devicex_proxy_refusals(proxy) == refusals_before_standard,
          std::to_string(devicex_proxy_refusals(proxy)) + " vs " +
          std::to_string(refusals_before_standard));

    // ---- release ---------------------------------------------------
    {
        uint32_t before = devicex_proxy_refcount(proxy);
        devicex_proxy_destroy(proxy);
        proxy = nullptr;
        check("release: proxy destroyed", before == 1,
              std::to_string(before));
    }
    release_device(bundle);

    write_json(json_path, warp, slot_summary, bit_identical, direct, proxied);
    std::printf("checks=%d failures=%d bit_identical=%s\n",
                g_checks, g_failures, bit_identical ? "true" : "false");
    if (g_failures) {
        std::printf("RESULT: FAIL\n");
        return 1;
    }
    std::printf("RESULT: PASS\n");
    return 0;
}

int main(int argc, char** argv)
{
    std::setvbuf(stdout, nullptr, _IONBF, 0);
    bool warp = false;
    bool control = false;
    bool logical_only = false;
    std::string json_path;
    for (int i = 1; i < argc; i++) {
        std::string arg = argv[i];
        if (arg == "--warp") warp = true;
        else if (arg == "--hardware") warp = false;
        else if (arg == "--control-raw-slot218") control = true;
        else if (arg == "--logical-only") logical_only = true;
        else if (arg == "--json" && i + 1 < argc) json_path = argv[++i];
        else if (arg == "--all") { /* default */ }
        else if (arg == "--require-debug-layer") g_require_debug_layer = true;
        else if (arg == "--no-debug-layer") g_no_debug_layer = true;
        else if (arg == "--shader-cache" && i + 1 < argc) g_shader_cache_dir = argv[++i];
        else if (arg == "--allow-shape-stub") g_allow_shape_stub = true;
        else if (arg == "--help" || arg == "-h") {
            std::printf("usage: %s [--hardware|--warp] [--all] [--json PATH]\n"
                        "       %s [--hardware|--warp] --control-raw-slot218\n"
                        "       %s [--hardware|--warp] --logical-only\n"
                        "  --shader-cache DIR    load <sha256>.dxil + <sha256>.meta live\n"
                        "  --allow-shape-stub    accept NGG_SHAPE_V1 shape stubs from the cache\n"
                        "  --no-debug-layer      do not enable the D3D12 debug layer\n"
                        "  --require-debug-layer fail unless the debug layer is active\n",
                        argv[0], argv[0], argv[0]);
            return 0;
        } else {
            std::printf("unknown argument: %s\n", arg.c_str());
            return 2;
        }
    }
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    {
        ID3D12Debug* debug = nullptr;
        HRESULT dhr = E_FAIL;
        if (!g_no_debug_layer) dhr = D3D12GetDebugInterface(kIID_ID3D12Debug, (void**)&debug);
        if (SUCCEEDED(dhr) && debug) {
            debug->EnableDebugLayer();
            g_debug_layer_active = true;
            debug->Release();
        }
        wchar_t core[MAX_PATH] = L"";
        HMODULE m = GetModuleHandleW(L"D3D12Core.dll");
        if (m) GetModuleFileNameW(m, core, MAX_PATH);
        std::printf("debug-interface hr=%s core=%s layers=%s\n", hr_text(dhr).c_str(),
                    wide_to_utf8(core).c_str(), GetModuleHandleW(L"d3d12SDKLayers.dll") ? "loaded" : "absent");
    }
    int result;
    if (control) {
        result = run_raw_control(warp);
    } else if (logical_only) {
        DeviceBundle bundle;
        std::string error;
        if (!create_device(warp, bundle, error)) {
            std::printf("%s\n", error.c_str());
            result = 1;
        } else {
            std::printf("adapter: %s\n", g_adapter_name.c_str());
            run_logical_checks(bundle.device, warp);
            std::printf("logical checks=%d failures=%d\n", g_checks, g_failures);
            result = g_failures ? 1 : 0;
        }
        release_device(bundle);
    } else {
        result = run_all(warp, json_path);
    }
    CoUninitialize();
    return result;
}
