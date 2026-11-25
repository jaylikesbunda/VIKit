#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <wrl/client.h>

#include <array>
#include <cmath>
#include <cstring>
#include <fstream>
#include <vector>
#include <cstdint>
#include <cstdio>
#include <cstdlib>

#include "present_shaders.h"

using Microsoft::WRL::ComPtr;

namespace {
constexpr DXGI_FORMAT color_format = DXGI_FORMAT_R8G8B8A8_UNORM;
constexpr unsigned buffer_count = 2;
constexpr const char* window_class = "VIKitPresentationFixture";
constexpr const char* shader_id = "present.hlsl:VSMain+PSMain";
constexpr const char* pipeline_id = "vikit.present.triangle.v1";

struct Failure {
    const char* stage;
    const char* operation;
    HRESULT code;
};

void require(const char* stage, const char* operation, HRESULT code) {
    if (FAILED(code)) throw Failure{stage, operation, code};
}

HRESULT last_error() {
    const DWORD error = GetLastError();
    return error ? HRESULT_FROM_WIN32(error) : E_FAIL;
}

#include "asset.h"

#ifdef VICE_AUTHORED_STARTUP
extern "C" {
__declspec(dllimport) long XGameRuntimeInitialize(void);
__declspec(dllimport) void XGameRuntimeUninitialize(void);
__declspec(dllimport) long XPackageMount(const char* identifier, void** out);
__declspec(dllimport) long XPackageGetMountPath(void* mount, size_t size,
                                                char* path, size_t* used);
__declspec(dllimport) void XPackageUnmount(void* mount);
__declspec(dllimport) int MysteryInitialize(int mode);
}

constexpr char boot_manifest[] = "vice-authored-pack/1\nui/first-frame\n";

struct BootMount {
    bool initialized = false;
    void* handle = nullptr;
    ~BootMount() { close(); }
    void close() {
        if (handle) { XPackageUnmount(handle); handle = nullptr; }
        if (initialized) { XGameRuntimeUninitialize(); initialized = false; }
    }
};
#endif

struct Window {
    HWND handle = nullptr;
    unsigned resize_events = 0;
    unsigned input_events = 0;

    static LRESULT CALLBACK dispatch(HWND hwnd, UINT message, WPARAM key, LPARAM value) {
        if (message == WM_NCCREATE) {
            const auto* request = reinterpret_cast<const CREATESTRUCTA*>(value);
            SetWindowLongPtrA(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(request->lpCreateParams));
        }
        auto* self = reinterpret_cast<Window*>(GetWindowLongPtrA(hwnd, GWLP_USERDATA));
        if (self && message == WM_SIZE && key != SIZE_MINIMIZED) ++self->resize_events;
        if (self && message == WM_KEYDOWN && key == VK_F8) {
            ++self->input_events;
            return 0;
        }
        return DefWindowProcA(hwnd, message, key, value);
    }

    void open() {
        WNDCLASSA wc{};
        wc.lpfnWndProc = dispatch;
        wc.hInstance = GetModuleHandleA(nullptr);
        wc.lpszClassName = window_class;
        if (!RegisterClassA(&wc)) throw Failure{"window", "RegisterClassA", last_error()};
        handle = CreateWindowExA(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, window_class,
                                 "VIKit presentation rehearsal", WS_OVERLAPPEDWINDOW,
                                 80, 80, 360, 270, nullptr, nullptr, wc.hInstance, this);
        if (!handle) throw Failure{"window", "CreateWindowExA", last_error()};
        ShowWindow(handle, SW_SHOWNOACTIVATE);
        pump();
    }

    void pump() const {
        MSG msg{};
        while (PeekMessageA(&msg, handle, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageA(&msg);
        }
    }

    void close() {
        if (handle) {
            DestroyWindow(handle);
            handle = nullptr;
        }
        UnregisterClassA(window_class, GetModuleHandleA(nullptr));
    }
};

struct Run {
    Window window;
    Asset asset;
    Readback readback;
    ComPtr<ID3D12Resource> texture_upload;
    bool asset_upload_completed = false;
    std::vector<const char*> milestones;
    UINT srv_register = 0;
    bool pso_attempted = false;
    bool pso_created = false;
    std::streamoff asset_bytes = -1;
    ComPtr<IDXGIFactory4> factory;
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<IDXGISwapChain3> swapchain;
    ComPtr<ID3D12DescriptorHeap> rtv_heap;
    ComPtr<ID3D12RootSignature> root;
    ComPtr<ID3D12PipelineState> pipeline;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> commands;
    ComPtr<ID3D12Fence> fence;
    std::array<ComPtr<ID3D12Resource>, buffer_count> buffers;
    HANDLE fence_event = nullptr;
    UINT64 fence_marker = 0;
    UINT descriptor_size = 0;
    UINT width = 0;
    UINT height = 0;
    unsigned frames = 0;
    unsigned resize_buffers = 0;
    unsigned backbuffer_mask = 0;
    bool dred_enabled = false;
    bool software_adapter = false;
    unsigned adapter_vendor = 0;
    bool teardown_clean = false;
    HRESULT teardown_status = S_OK;

    void open_device(bool warp) {
        ComPtr<ID3D12DeviceRemovedExtendedDataSettings> settings;
        if (SUCCEEDED(D3D12GetDebugInterface(IID_PPV_ARGS(&settings)))) {
            settings->SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
            settings->SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
            dred_enabled = true;
        }
        require("device", "CreateDXGIFactory2", CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)));
        ComPtr<IDXGIAdapter1> adapter;
        if (warp) {
            require("device", "EnumWarpAdapter", factory->EnumWarpAdapter(IID_PPV_ARGS(&adapter)));
            require("device", "D3D12CreateDevice(WARP)",
                    D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device)));
        } else {
            HRESULT last_result = DXGI_ERROR_UNSUPPORTED;
            for (UINT index = 0; ; ++index) {
                const HRESULT enumerated = factory->EnumAdapters1(index, &adapter);
                if (enumerated == DXGI_ERROR_NOT_FOUND) break;
                require("device", "EnumAdapters1", enumerated);
                DXGI_ADAPTER_DESC1 description{};
                require("device", "GetDesc1", adapter->GetDesc1(&description));
                if (description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) continue;
                last_result = D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device));
                if (SUCCEEDED(last_result)) break;
            }
            require("device", "D3D12CreateDevice(hardware)", last_result);
        }
        DXGI_ADAPTER_DESC1 description{};
        require("device", "GetDesc1", adapter->GetDesc1(&description));
        adapter_vendor = description.VendorId;
        software_adapter = (description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;

        D3D12_COMMAND_QUEUE_DESC queue_desc{};
        queue_desc.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        require("queue", "CreateCommandQueue", device->CreateCommandQueue(&queue_desc, IID_PPV_ARGS(&queue)));
        require("queue", "CreateCommandAllocator",
                device->CreateCommandAllocator(queue_desc.Type, IID_PPV_ARGS(&allocator)));
        require("queue", "CreateCommandList",
                device->CreateCommandList(0, queue_desc.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&commands)));
        commands->SetName(L"VIKit presentation commands");
        require("queue", "Close initial command list", commands->Close());
        require("queue", "CreateFence", device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)));
        fence_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (!fence_event) throw Failure{"queue", "CreateEventW", last_error()};
    }

    void update_client_size() {
        RECT client{};
        if (!GetClientRect(window.handle, &client) || client.right <= 0 || client.bottom <= 0) {
            throw Failure{"window", "GetClientRect", last_error()};
        }
        width = static_cast<UINT>(client.right);
        height = static_cast<UINT>(client.bottom);
    }

    void create_targets() {
        auto descriptor = rtv_heap->GetCPUDescriptorHandleForHeapStart();
        for (UINT i = 0; i < buffer_count; ++i) {
            require("swapchain_buffer", "GetBuffer", swapchain->GetBuffer(i, IID_PPV_ARGS(&buffers[i])));
            device->CreateRenderTargetView(buffers[i].Get(), nullptr, descriptor);
            descriptor.ptr += descriptor_size;
        }
        if (asset.active()) readback.allocate(device.Get(), buffers[0].Get());
    }

    void open_swapchain(bool reject_buffer) {
        update_client_size();
        DXGI_SWAP_CHAIN_DESC1 desc{};
        desc.Width = width;
        desc.Height = height;
        desc.Format = color_format;
        desc.SampleDesc.Count = 1;
        desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        desc.BufferCount = buffer_count;
        desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
        desc.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
        ComPtr<IDXGISwapChain1> base;
        require("swapchain", "CreateSwapChainForHwnd",
                factory->CreateSwapChainForHwnd(queue.Get(), window.handle, &desc, nullptr, nullptr, &base));
        require("swapchain", "QueryInterface IDXGISwapChain3", base.As(&swapchain));
        if (reject_buffer) {
            ComPtr<ID3D12Resource> unused;
            require("swapchain_buffer", "GetBuffer(out of range)", swapchain->GetBuffer(buffer_count, IID_PPV_ARGS(&unused)));
            throw Failure{"control", "out-of-range buffer was accepted", E_UNEXPECTED};
        }
        D3D12_DESCRIPTOR_HEAP_DESC heap{};
        heap.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
        heap.NumDescriptors = buffer_count;
        require("swapchain_buffer", "CreateDescriptorHeap", device->CreateDescriptorHeap(&heap, IID_PPV_ARGS(&rtv_heap)));
        descriptor_size = device->GetDescriptorHandleIncrementSize(heap.Type);
        create_targets();
    }

    void create_pipeline() {
        D3D12_ROOT_SIGNATURE_DESC signature{};
        D3D12_DESCRIPTOR_RANGE range{};
        D3D12_ROOT_PARAMETER table{};
        D3D12_STATIC_SAMPLER_DESC sampler{};
        if (asset.active()) {
            range.RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_SRV;
            range.NumDescriptors = 1;
            range.BaseShaderRegister = srv_register;
            table.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
            table.DescriptorTable = {1, &range};
            table.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
            sampler.Filter = D3D12_FILTER_MIN_MAG_MIP_POINT;
            sampler.AddressU = sampler.AddressV = sampler.AddressW = D3D12_TEXTURE_ADDRESS_MODE_WRAP;
            sampler.MaxAnisotropy = 1;
            sampler.ComparisonFunc = D3D12_COMPARISON_FUNC_ALWAYS;
            sampler.MaxLOD = D3D12_FLOAT32_MAX;
            sampler.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
            signature.NumParameters = signature.NumStaticSamplers = 1;
            signature.pParameters = &table;
            signature.pStaticSamplers = &sampler;
            signature.Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;
        }
        ComPtr<ID3DBlob> blob;
        require("pso", "D3D12SerializeRootSignature",
                D3D12SerializeRootSignature(&signature, D3D_ROOT_SIGNATURE_VERSION_1, &blob, nullptr));
        require("pso", "CreateRootSignature", device->CreateRootSignature(
                    0, blob->GetBufferPointer(), blob->GetBufferSize(), IID_PPV_ARGS(&root)));
        D3D12_GRAPHICS_PIPELINE_STATE_DESC desc{};
        desc.pRootSignature = root.Get();
        desc.VS = {present_vs, sizeof present_vs};
        desc.PS = {present_ps, sizeof present_ps};
        const D3D12_INPUT_ELEMENT_DESC elements[] = {
            {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
            {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 12, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        };
        if (asset.active()) {
            desc.VS = {asset_vs, sizeof asset_vs};
            desc.PS = {asset_ps, sizeof asset_ps};
            desc.InputLayout = {elements, 2};
        }
        desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
        desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        desc.RasterizerState.DepthClipEnable = TRUE;
        desc.SampleMask = UINT_MAX;
        desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        desc.NumRenderTargets = 1;
        desc.RTVFormats[0] = color_format;
        desc.SampleDesc.Count = 1;
        pso_attempted = true;
        require("pso", "CreateGraphicsPipelineState", device->CreateGraphicsPipelineState(&desc, IID_PPV_ARGS(&pipeline)));
        pso_created = true;
        pipeline->SetName(asset.active() ? L"vikit.present.asset.v1" : L"vikit.present.triangle.v1");
    }

    HRESULT drain() {
        const UINT64 value = ++fence_marker;
        HRESULT hr = queue->Signal(fence.Get(), value);
        if (FAILED(hr)) return hr;
        if (fence->GetCompletedValue() < value) {
            hr = fence->SetEventOnCompletion(value, fence_event);
            if (FAILED(hr)) return hr;
            const DWORD waited = WaitForSingleObject(fence_event, 5000);
            if (waited == WAIT_TIMEOUT) return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
            if (waited != WAIT_OBJECT_0) return last_error();
        }
        if (fence->GetCompletedValue() == UINT64_MAX) return device->GetDeviceRemovedReason();
        return S_OK;
    }

    void upload_asset() {
        if (!asset.active()) return;
        require("asset_upload", "Reset allocator", allocator->Reset());
        require("asset_upload", "Reset command list", commands->Reset(allocator.Get(), nullptr));
        texture_upload = record_asset_upload(device.Get(), commands.Get(), asset);
        require("asset_upload", "Close upload commands", commands->Close());
        ID3D12CommandList* lists[] = {commands.Get()};
        queue->ExecuteCommandLists(1, lists);
        require("asset_upload", "Fence after texture upload", drain());
        asset_upload_completed = true;
        milestones.push_back("upload");
        texture_upload.Reset();
    }

    void draw() {
        const UINT index = swapchain->GetCurrentBackBufferIndex();
        require("draw", "Reset allocator", allocator->Reset());
        require("draw", "Reset command list", commands->Reset(allocator.Get(), pipeline.Get()));
        D3D12_RESOURCE_BARRIER barrier{};
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barrier.Transition = {buffers[index].Get(), D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                              D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET};
        commands->ResourceBarrier(1, &barrier);

        auto render_target = rtv_heap->GetCPUDescriptorHandleForHeapStart();
        render_target.ptr += index * descriptor_size;
        constexpr float background[] = {0.03f, 0.07f, 0.12f, 1.0f};
        commands->ClearRenderTargetView(render_target, background, 0, nullptr);
        commands->OMSetRenderTargets(1, &render_target, FALSE, nullptr);
        const D3D12_VIEWPORT viewport{0, 0, static_cast<float>(width), static_cast<float>(height), 0, 1};
        const D3D12_RECT scissor{0, 0, static_cast<LONG>(width), static_cast<LONG>(height)};
        commands->RSSetViewports(1, &viewport);
        commands->RSSetScissorRects(1, &scissor);
        commands->SetGraphicsRootSignature(root.Get());
        commands->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        UINT vertex_count = 3;
        if (asset.active()) {
            ID3D12DescriptorHeap* heaps[] = {asset.srv.Get()};
            commands->SetDescriptorHeaps(1, heaps);
            commands->SetGraphicsRootDescriptorTable(0, asset.srv->GetGPUDescriptorHandleForHeapStart());
            commands->IASetVertexBuffers(0, 1, &asset.view);
            vertex_count = static_cast<UINT>(asset.vertices.size());
        }
        commands->DrawInstanced(vertex_count, 1, 0, 0);

        barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_RENDER_TARGET;
        if (asset.active()) {
            barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
            commands->ResourceBarrier(1, &barrier);
            readback.record(commands.Get(), buffers[index].Get());
            barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_SOURCE;
        }
        barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_PRESENT;
        commands->ResourceBarrier(1, &barrier);
        require("draw", "Close command list", commands->Close());
        ID3D12CommandList* submitted[] = {commands.Get()};
        queue->ExecuteCommandLists(1, submitted);
        const HRESULT present = swapchain->Present(1, 0);
        if (present != S_OK) throw Failure{"present", "IDXGISwapChain::Present", present};
        ++frames;
        backbuffer_mask |= 1u << index;
        require("present", "Fence after Present", drain());
        if (asset.active()) readback.measure();
        window.pump();
    }

    void resize() {
        const unsigned before = window.resize_events;
        const UINT old_width = width;
        const UINT old_height = height;
        if (!SetWindowPos(window.handle, nullptr, 0, 0, 458, 338, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)) {
            throw Failure{"resize", "SetWindowPos", last_error()};
        }
        window.pump();
        update_client_size();
        if (window.resize_events <= before || (width == old_width && height == old_height)) {
            throw Failure{"resize", "No client change or WM_SIZE", E_FAIL};
        }
        for (auto& buffer : buffers) buffer.Reset();
        require("resize", "ResizeBuffers", swapchain->ResizeBuffers(buffer_count, width, height, color_format, 0));
        ++resize_buffers;
        create_targets();
    }

    void post_input() {
        if (!PostMessageA(window.handle, WM_KEYDOWN, VK_F8, 1)) {
            throw Failure{"input", "PostMessageA", last_error()};
        }
        window.pump();
        if (!window.input_events) throw Failure{"input", "WM_KEYDOWN not dispatched", E_FAIL};
    }

    void close() {
        if (queue && fence && fence_event) teardown_status = drain();
        for (auto& buffer : buffers) buffer.Reset();
        readback.buffer.Reset();
        texture_upload.Reset();
        asset.vertex_buffer.Reset();
        asset.texture.Reset();
        asset.srv.Reset();
        commands.Reset();
        allocator.Reset();
        pipeline.Reset();
        root.Reset();
        rtv_heap.Reset();
        swapchain.Reset();
        fence.Reset();
        queue.Reset();
        device.Reset();
        factory.Reset();
        if (fence_event) CloseHandle(fence_event);
        fence_event = nullptr;
        window.close();
        teardown_clean = teardown_status == S_OK;
    }
};

struct RemovedDevice {
    HRESULT reason = S_OK;
    HRESULT breadcrumbs_status = E_NOINTERFACE;
    HRESULT fault_status = E_NOINTERFACE;
    unsigned long long fault_address = 0;
    unsigned pending_breadcrumbs = 0;
};

RemovedDevice collect_dred(ID3D12Device* device) {
    RemovedDevice data;
    if (!device) return data;
    data.reason = device->GetDeviceRemovedReason();
    if (data.reason == S_OK) return data;
    ComPtr<ID3D12DeviceRemovedExtendedData1> dred;
    const HRESULT query = device->QueryInterface(IID_PPV_ARGS(&dred));
    if (FAILED(query)) {
        data.breadcrumbs_status = data.fault_status = query;
        return data;
    }
    D3D12_DRED_AUTO_BREADCRUMBS_OUTPUT1 breadcrumbs{};
    D3D12_DRED_PAGE_FAULT_OUTPUT1 fault{};
    data.breadcrumbs_status = dred->GetAutoBreadcrumbsOutput1(&breadcrumbs);
    data.fault_status = dred->GetPageFaultAllocationOutput1(&fault);
    data.fault_address = static_cast<unsigned long long>(fault.PageFaultVA);
    for (auto* node = breadcrumbs.pHeadAutoBreadcrumbNode; node && data.pending_breadcrumbs < 1024;
         node = node->pNext) {
        ++data.pending_breadcrumbs;
    }
    return data;
}

bool write_receipt(const char* path, const Run& run, bool warp, bool negative,
                   const Failure& failure, const RemovedDevice& removed) {
    FILE* file = std::fopen(path, "wb");
    if (!file) return false;
    std::fprintf(file,
                 "{\"schema\":\"vikit/presentation/1\",\"warp_requested\":%s,\"software_adapter\":%s,"
                 "\"adapter_vendor\":%u,\"negative_control\":%s,\"frames_presented\":%u,"
                 "\"backbuffer_mask\":%u,\"resize_events\":%u,\"resize_buffers\":%u,"
                 "\"input_messages\":%u,\"input_source\":\"authored_win32_message\","
                 "\"shader\":\"%s\",\"pso\":\"%s\",\"dred_enabled\":%s,"
                 "\"asset_vertices\":%u,\"texture_width\":%u,\"texture_height\":%u,"
                 "\"asset_upload_completed\":%s,"
                 "\"readback_hash\":\"%016llx\",\"drawn_pixels\":%u,"
                 "\"device_removed_reason\":\"0x%08lx\",\"dred_breadcrumbs_hr\":\"0x%08lx\","
                 "\"dred_page_fault_hr\":\"0x%08lx\",\"dred_fault_address\":\"0x%llx\","
                 "\"dred_breadcrumb_nodes\":%u,\"teardown_clean\":%s,\"teardown_hr\":\"0x%08lx\",",
                 warp ? "true" : "false", run.software_adapter ? "true" : "false",
                 run.adapter_vendor, negative ? "true" : "false", run.frames,
                 run.backbuffer_mask, run.window.resize_events, run.resize_buffers, run.window.input_events,
                 run.asset.active() ? "present.hlsl:AssetVS+AssetPS" : shader_id,
                 run.asset.active() ? "vikit.present.asset.v1" : pipeline_id,
                 run.dred_enabled ? "true" : "false", static_cast<unsigned>(run.asset.vertices.size()),
                 run.asset.width, run.asset.height, run.asset_upload_completed ? "true" : "false",
                 static_cast<unsigned long long>(run.readback.hash),
                 run.readback.drawn_pixels,
                 static_cast<unsigned long>(removed.reason), static_cast<unsigned long>(removed.breadcrumbs_status),
                 static_cast<unsigned long>(removed.fault_status), removed.fault_address, removed.pending_breadcrumbs,
                 run.teardown_clean ? "true" : "false", static_cast<unsigned long>(run.teardown_status));
    std::fputs("\"milestones\":[", file);
    for (size_t i = 0; i < run.milestones.size(); ++i) {
        if (i) std::fputc(',', file);
        std::fprintf(file, "\"%s\"", run.milestones[i]);
    }
    std::fputs("],\"resource\":", file);
#ifdef VICE_AUTHORED_STARTUP
    if (run.asset_bytes >= 0) {
        std::fprintf(file,
            "{\"alias\":\"ui/first-frame\",\"archive\":\"boot.pack\",\"offset\":%zu,"
            "\"payload_bytes\":%lld}", sizeof(boot_manifest) - 1,
            static_cast<long long>(run.asset_bytes));
    } else {
        std::fputs("null", file);
    }
#else
    std::fputs("null", file);
#endif
    std::fputs(",\"first_frame_pipeline\":{\"pso_attempted\":", file);
    std::fputs(run.pso_attempted ? "true" : "false", file);
    std::fputs(",\"pso_created\":", file);
    std::fputs(run.pso_created ? "true" : "false", file);
    std::fprintf(file, ",\"root_signature_version\":1,\"asset_srv\":");
    if (run.asset.active()) {
        std::fprintf(file,
            "{\"register\":%u,\"space\":0,\"root_parameter\":0,\"visibility\":\"pixel\","
            "\"type\":\"Texture2D<float4>\"}", run.srv_register);
    } else {
        std::fputs("null", file);
    }
    std::fputs(",\"sampler\":", file);
    if (run.asset.active()) {
        std::fputs("{\"register\":0,\"space\":0,\"filter\":\"point\",\"address\":\"wrap\"}", file);
    } else {
        std::fputs("null", file);
    }
    std::fputs(",\"vertex_elements\":", file);
    if (run.asset.active()) {
        std::fputs("[{\"semantic\":\"POSITION\",\"format\":\"float3\",\"slot\":0,\"offset\":0},"
                   "{\"semantic\":\"TEXCOORD\",\"format\":\"float2\",\"slot\":0,\"offset\":12}]", file);
    } else {
        std::fputs("[]", file);
    }
    std::fputs(",\"primitive\":\"triangle\",\"render_target\":\"RGBA8\",\"samples\":1},", file);
    if (failure.stage) {
        std::fprintf(file, "\"first_failure\":{\"stage\":\"%s\",\"operation\":\"%s\",\"hresult\":\"0x%08lx\"}}\n",
                     failure.stage, failure.operation, static_cast<unsigned long>(failure.code));
    } else {
        std::fputs("\"first_failure\":null}\n", file);
    }
    return std::fclose(file) == 0;
}
}  // namespace

int main() {
    const char* receipt = std::getenv("VICE_PRESENT_RECEIPT");
    if (!receipt) return 2;
    const bool warp = std::getenv("VICE_PRESENT_WARP") != nullptr;
    const bool reject_buffer = std::getenv("VICE_PRESENT_BAD_BUFFER") != nullptr;
    Run run;
    Failure failure{nullptr, nullptr, S_OK};
#ifdef VICE_AUTHORED_STARTUP
    run.srv_register = std::getenv("VICE_STARTUP_BAD_PSO") ? 1u : 0u;
    BootMount mount;
#endif
    try {
#ifdef VICE_AUTHORED_STARTUP
        if (std::getenv("VICE_STARTUP_BAD_IMPORT")) MysteryInitialize(7);
        require("runtime_init", "XGameRuntimeInitialize", XGameRuntimeInitialize());
        mount.initialized = true;
        run.milestones.push_back("runtime_init");
        require("content_mount", "XPackageMount",
                XPackageMount("authored-first-frame", &mount.handle));
        char mount_path[4096]{};
        size_t mount_used = 0;
        require("content_mount", "XPackageGetMountPath",
                XPackageGetMountPath(mount.handle, sizeof mount_path, mount_path, &mount_used));
        run.milestones.push_back("content_mount");
        char pack_path[4200]{};
        std::snprintf(pack_path, sizeof pack_path, "%s\\boot.pack", mount_path);
        std::ifstream input(pack_path, std::ios::binary);
        if (!input) {
            throw Failure{"resource_read", "Open boot.pack",
                          HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)};
        }
        char prefix[sizeof(boot_manifest) - 1];
        input.read(prefix, sizeof prefix);
        if (!input || std::memcmp(prefix, boot_manifest, sizeof prefix) != 0) {
            throw Failure{"resource_resolve", "Resolve ui/first-frame", E_INVALIDARG};
        }
        run.milestones.push_back("resource_resolve");
        run.asset_bytes = run.asset.load(input);
        run.milestones.push_back("resource_read");
#else
        run.asset.load(std::getenv("VICE_PRESENT_ASSET"));
#endif
        run.window.open();
        run.open_device(warp);
        run.milestones.push_back("device");
        run.create_pipeline();
        run.milestones.push_back("pso");
        run.open_swapchain(reject_buffer);
        run.milestones.push_back("swapchain");
        run.upload_asset();
        run.draw();
        run.milestones.push_back("first_present");
        run.draw();
        run.resize();
        run.post_input();
        run.draw();
        run.draw();
    } catch (const Failure& first) {
        failure = first;
    }
    const auto removed = collect_dred(run.device.Get());
    run.close();
#ifdef VICE_AUTHORED_STARTUP
    mount.close();
    if (run.teardown_clean) run.milestones.push_back("teardown");
#endif
    if (!failure.stage && FAILED(run.teardown_status)) {
        failure = {"teardown", "Wait for last frame", run.teardown_status};
    }
    if (!write_receipt(receipt, run, warp, reject_buffer, failure, removed)) return 3;
    if (failure.stage) return 1;
    return 0;
}
