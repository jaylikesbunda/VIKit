// Standalone Windows D3D12 witness; no gdk-host or title inputs.
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <wrl/client.h>

#include <cstdint>
#include <cstdio>
#include <cstring>

namespace {
using Microsoft::WRL::ComPtr;

constexpr UINT kWidth = 16;
constexpr UINT kHeight = 8;
constexpr UINT kTexelBytes = 4;
constexpr UINT64 kFenceValue = 1;
constexpr DWORD kTimeoutMs = 10000;
constexpr DXGI_FORMAT kFormat = DXGI_FORMAT_R8G8B8A8_UNORM;

struct Failure {
    const char* stage;
    HRESULT hr;
    const char* context;
};

void Check(HRESULT hr, const char* stage, const char* context = nullptr)
{
    if (FAILED(hr)) {
        throw Failure{stage, hr, context};
    }
}

class Event {
public:
    Event() : handle_(CreateEventW(nullptr, FALSE, FALSE, nullptr))
    {
        if (!handle_) {
            throw Failure{"CreateEventW", HRESULT_FROM_WIN32(GetLastError()), nullptr};
        }
    }
    ~Event() { CloseHandle(handle_); }
    Event(const Event&) = delete;
    Event& operator=(const Event&) = delete;
    HANDLE Get() const { return handle_; }

private:
    HANDLE handle_;
};

struct Options {
    bool warp = false;
    bool partial = false;
};

Options ParseOptions(int argc, char** argv)
{
    Options options;
    for (int i = 1; i < argc; ++i) {
        if (std::strcmp(argv[i], "--warp") == 0 && !options.warp) {
            options.warp = true;
        } else if (std::strcmp(argv[i], "--partial-copy") == 0 && !options.partial) {
            options.partial = true;
        } else {
            std::fprintf(stderr, "usage: queue_copy.exe [--warp] [--partial-copy]\n");
            throw Failure{"arguments", E_INVALIDARG, nullptr};
        }
    }
    return options;
}

ComPtr<ID3D12Device> CreateDevice(bool warp, DXGI_ADAPTER_DESC1& desc)
{
    ComPtr<IDXGIFactory4> factory;
    Check(CreateDXGIFactory1(IID_PPV_ARGS(factory.GetAddressOf())), "CreateDXGIFactory1");
    ComPtr<ID3D12Device> device;
    if (warp) {
        ComPtr<IDXGIAdapter1> adapter;
        Check(factory->EnumWarpAdapter(IID_PPV_ARGS(adapter.GetAddressOf())), "EnumWarpAdapter");
        Check(adapter->GetDesc1(&desc), "GetDesc1", "WARP");
        Check(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_11_0,
                                IID_PPV_ARGS(device.GetAddressOf())),
              "D3D12CreateDevice", "WARP, feature level 11_0");
        return device;
    }

    HRESULT lastCreate = DXGI_ERROR_NOT_FOUND;
    for (UINT index = 0; ; ++index) {
        ComPtr<IDXGIAdapter1> adapter;
        const HRESULT hr = factory->EnumAdapters1(index, adapter.GetAddressOf());
        if (hr == DXGI_ERROR_NOT_FOUND) {
            break;
        }
        Check(hr, "EnumAdapters1");
        Check(adapter->GetDesc1(&desc), "GetDesc1", "hardware enumeration");
        if ((desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0) {
            continue;
        }
        lastCreate = D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_11_0,
                                       IID_PPV_ARGS(device.ReleaseAndGetAddressOf()));
        if (SUCCEEDED(lastCreate)) {
            return device;
        }
    }
    throw Failure{"D3D12CreateDevice", lastCreate,
                  "no non-software DXGI adapter could create a D3D12 feature level 11_0 device"};
}

struct QueueWork {
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    const char* name;

    QueueWork(ID3D12Device* device, D3D12_COMMAND_LIST_TYPE type, const char* label)
        : name(label)
    {
        D3D12_COMMAND_QUEUE_DESC desc{};
        desc.Type = type;
        Check(device->CreateCommandQueue(&desc, IID_PPV_ARGS(queue.GetAddressOf())),
              "CreateCommandQueue", name);
        Check(device->CreateCommandAllocator(type, IID_PPV_ARGS(allocator.GetAddressOf())),
              "CreateCommandAllocator", name);
        Check(device->CreateCommandList(0, type, allocator.Get(), nullptr,
                                        IID_PPV_ARGS(list.GetAddressOf())),
              "CreateCommandList", name);
        Check(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(fence.GetAddressOf())),
              "CreateFence", name);
    }

    void Submit() const
    {
        Check(list->Close(), "Close command list", name);
        ID3D12CommandList* const lists[] = {list.Get()};
        queue->ExecuteCommandLists(1, lists);
        Check(queue->Signal(fence.Get(), kFenceValue), "Signal fence", name);
    }
};

D3D12_RESOURCE_BARRIER Transition(ID3D12Resource* resource, D3D12_RESOURCE_STATES before,
                                 D3D12_RESOURCE_STATES after)
{
    D3D12_RESOURCE_BARRIER barrier{};
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition.pResource = resource;
    barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    barrier.Transition.StateBefore = before;
    barrier.Transition.StateAfter = after;
    return barrier;
}

ComPtr<ID3D12Resource> MakeResource(ID3D12Device* device, D3D12_HEAP_TYPE type,
                                    const D3D12_RESOURCE_DESC& desc,
                                    D3D12_RESOURCE_STATES initial, const char* name)
{
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = type;
    heap.CreationNodeMask = 1;
    heap.VisibleNodeMask = 1;
    ComPtr<ID3D12Resource> resource;
    Check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, initial, nullptr,
                                           IID_PPV_ARGS(resource.GetAddressOf())),
          "CreateCommittedResource", name);
    return resource;
}

D3D12_TEXTURE_COPY_LOCATION Subresource(ID3D12Resource* resource)
{
    D3D12_TEXTURE_COPY_LOCATION location{};
    location.pResource = resource;
    location.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    location.SubresourceIndex = 0;
    return location;
}

void WaitForCopy(ID3D12Fence* fence, const Event& done)
{
    Check(fence->SetEventOnCompletion(kFenceValue, done.Get()), "SetEventOnCompletion", "copy");
    const DWORD wait = WaitForSingleObject(done.Get(), kTimeoutMs);
    if (wait == WAIT_TIMEOUT) {
        throw Failure{"WaitForSingleObject", HRESULT_FROM_WIN32(WAIT_TIMEOUT),
                      "copy fence did not complete within 10 s"};
    }
    if (wait == WAIT_FAILED) {
        throw Failure{"WaitForSingleObject", HRESULT_FROM_WIN32(GetLastError()), "copy"};
    }
    if (wait != WAIT_OBJECT_0) {
        throw Failure{"WaitForSingleObject", E_UNEXPECTED, "copy"};
    }
}

int Run(const Options& options)
{
    DXGI_ADAPTER_DESC1 adapter{};
    const auto device = CreateDevice(options.warp, adapter);
    const bool software = (adapter.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0;
    const Event done;
    const QueueWork producer(device.Get(), D3D12_COMMAND_LIST_TYPE_DIRECT, "producer");
    const QueueWork copy(device.Get(), D3D12_COMMAND_LIST_TYPE_COPY, "copy");

    D3D12_RESOURCE_DESC texture{};
    texture.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    texture.Width = kWidth;
    texture.Height = kHeight;
    texture.DepthOrArraySize = 1;
    texture.MipLevels = 1;
    texture.Format = kFormat;
    texture.SampleDesc.Count = 1;
    texture.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
    texture.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
    const auto source = MakeResource(device.Get(), D3D12_HEAP_TYPE_DEFAULT, texture,
                                     D3D12_RESOURCE_STATE_COMMON, "source texture");
    const auto dest = MakeResource(device.Get(), D3D12_HEAP_TYPE_DEFAULT, texture,
                                   D3D12_RESOURCE_STATE_COMMON, "destination texture");

    D3D12_DESCRIPTOR_HEAP_DESC rtvDesc{};
    rtvDesc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
    rtvDesc.NumDescriptors = 2;
    rtvDesc.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_NONE;
    ComPtr<ID3D12DescriptorHeap> rtv;
    Check(device->CreateDescriptorHeap(&rtvDesc, IID_PPV_ARGS(rtv.GetAddressOf())),
          "CreateDescriptorHeap", "RTV");
    const auto sourceRtv = rtv->GetCPUDescriptorHandleForHeapStart();
    auto destRtv = sourceRtv;
    destRtv.ptr += device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
    device->CreateRenderTargetView(source.Get(), nullptr, sourceRtv);
    device->CreateRenderTargetView(dest.Get(), nullptr, destRtv);

    D3D12_PLACED_SUBRESOURCE_FOOTPRINT footprint{};
    UINT64 readbackBytes = 0;
    device->GetCopyableFootprints(&texture, 0, 1, 0, &footprint, nullptr, nullptr, &readbackBytes);
    constexpr SIZE_T rowBytes = kWidth * kTexelBytes;
    const auto rowPitch = static_cast<SIZE_T>(footprint.Footprint.RowPitch);
    const auto offset = static_cast<SIZE_T>(footprint.Offset);
    const SIZE_T readEnd = offset + (kHeight - 1) * rowPitch + rowBytes;
    if (rowPitch < rowBytes || readbackBytes == UINT64_MAX || readEnd > readbackBytes) {
        throw Failure{"GetCopyableFootprints", E_UNEXPECTED, "invalid readback footprint"};
    }
    D3D12_RESOURCE_DESC buffer{};
    buffer.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    buffer.Width = readbackBytes;
    buffer.Height = 1;
    buffer.DepthOrArraySize = 1;
    buffer.MipLevels = 1;
    buffer.SampleDesc.Count = 1;
    buffer.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    const auto readback = MakeResource(device.Get(), D3D12_HEAP_TYPE_READBACK, buffer,
                                       D3D12_RESOURCE_STATE_COPY_DEST, "readback buffer");

    const D3D12_RESOURCE_BARRIER toRtv[] = {
        Transition(source.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET),
        Transition(dest.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET),
    };
    producer.list->ResourceBarrier(2, toRtv);
    const float redClear[] = {1.0f, 0.0f, 0.0f, 1.0f};
    const float blueClear[] = {0.0f, 0.0f, 1.0f, 1.0f};
    producer.list->ClearRenderTargetView(sourceRtv, redClear, 0, nullptr);
    producer.list->ClearRenderTargetView(destRtv, blueClear, 0, nullptr);
    const D3D12_RESOURCE_BARRIER toCommon[] = {
        Transition(source.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON),
        Transition(dest.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON),
    };
    producer.list->ResourceBarrier(2, toCommon);
    producer.Submit();

    // GPU-side dependency: no CPU wait on the producer fence.
    Check(copy.queue->Wait(producer.fence.Get(), kFenceValue), "Wait for producer fence", "copy");
    const D3D12_RESOURCE_BARRIER toCopy[] = {
        Transition(source.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE),
        Transition(dest.Get(), D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST),
    };
    copy.list->ResourceBarrier(2, toCopy);
    const auto sourceLocation = Subresource(source.Get());
    const auto destLocation = Subresource(dest.Get());
    const D3D12_BOX leftHalf{0, 0, 0, kWidth / 2, kHeight, 1};
    copy.list->CopyTextureRegion(&destLocation, 0, 0, 0, &sourceLocation,
                                 options.partial ? &leftHalf : nullptr);

    const auto toCopySource = Transition(dest.Get(), D3D12_RESOURCE_STATE_COPY_DEST,
                                         D3D12_RESOURCE_STATE_COPY_SOURCE);
    copy.list->ResourceBarrier(1, &toCopySource);
    D3D12_TEXTURE_COPY_LOCATION readbackLocation{};
    readbackLocation.pResource = readback.Get();
    readbackLocation.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    readbackLocation.PlacedFootprint = footprint;
    copy.list->CopyTextureRegion(&readbackLocation, 0, 0, 0, &destLocation, nullptr);
    copy.Submit();

    WaitForCopy(copy.fence.Get(), done);
    const UINT64 producerCompleted = producer.fence->GetCompletedValue();
    const UINT64 copyCompleted = copy.fence->GetCompletedValue();
    const HRESULT removed = device->GetDeviceRemovedReason();
    if (removed != S_OK) {
        throw Failure{"GetDeviceRemovedReason", removed, nullptr};
    }
    if (producerCompleted != kFenceValue || copyCompleted != kFenceValue) {
        std::fprintf(stderr, "completed fences: producer=%llu copy=%llu; expected 1 each\n",
                     static_cast<unsigned long long>(producerCompleted),
                     static_cast<unsigned long long>(copyCompleted));
        throw Failure{"GetCompletedValue", E_UNEXPECTED, nullptr};
    }

    const D3D12_RANGE cpuRead{offset, readEnd};
    void* mapped = nullptr;
    Check(readback->Map(0, &cpuRead, &mapped), "Map", "readback");
    const auto* pixels = static_cast<const unsigned char*>(mapped) + offset;
    constexpr unsigned char expectedRed[kTexelBytes] = {255, 0, 0, 255};
    constexpr unsigned char blueTexel[kTexelBytes] = {0, 0, 255, 255};
    UINT red = 0;
    UINT blue = 0;
    UINT mismatches = 0;
    for (UINT y = 0; y < kHeight; ++y) {
        const auto* row = pixels + y * rowPitch;
        for (UINT x = 0; x < kWidth; ++x) {
            const auto* texel = row + x * kTexelBytes;
            // The oracle always expects red, including in the partial-copy control.
            if (std::memcmp(texel, expectedRed, kTexelBytes) == 0) {
                ++red;
            } else {
                ++mismatches;
            }
            if (std::memcmp(texel, blueTexel, kTexelBytes) == 0) {
                ++blue;
            }
        }
    }
    const D3D12_RANGE noCpuWrites{0, 0};
    readback->Unmap(0, &noCpuWrites);

    std::printf("{\"scenario\":\"%s\",\"software\":%s,\"red\":%u,\"blue\":%u,\"total\":%u,"
                "\"producer_fence\":%llu,\"copy_fence\":%llu,\"mismatches\":%u,\"status\":\"%s\"}\n",
                options.partial ? "partial-copy" : "full-copy", software ? "true" : "false",
                red, blue, kWidth * kHeight, static_cast<unsigned long long>(producerCompleted),
                static_cast<unsigned long long>(copyCompleted), mismatches,
                mismatches == 0 ? "pass" : "mismatch");
    return mismatches == 0 ? 0 : 1;
}
} // namespace

int main(int argc, char** argv)
{
    try {
        return Run(ParseOptions(argc, argv));
    } catch (const Failure& error) {
        std::fprintf(stderr, "%s%s%s: HRESULT=0x%08lX\n", error.stage,
                     error.context ? " - " : "", error.context ? error.context : "",
                     static_cast<unsigned long>(error.hr));
        return 2;
    }
}
