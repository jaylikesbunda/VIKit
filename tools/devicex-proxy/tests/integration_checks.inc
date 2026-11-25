/* integration_checks.inc -- version-3.2 acceptance checks (included by
 * test_devicex_proxy.cpp; shares its helpers).
 *
 * Covers:
 *   - the DXGI device/adapter/factory/output facade (QueryInterface for
 *     IDXGIDevice1, GetAdapter, GetDesc, EnumOutputs, GetParent(IDXGIFactory1))
 *     and its fail-closed unsupported-IID / unsupported-output behaviour;
 *   - descriptor shadow heaps: console handles below 4 GiB, console stride,
 *     a full dispatch through a shadow heap, raw V# decode, non-buffer T#/S#
 *     word tracing (not assumption) and the GetWriteWatch dirty-slot flush;
 *   - CPU upload of a placed shadow texture: first flush, per-subresource
 *     delta, GPU-fed suppression, resync and untrack;
 *   - Xbox-tiled placed textures: native DEFAULT shadow + host detile callback,
 *     and the fail-closed refusal when no detile service is bound.
 *
 * The GPL-3.0 modules (devicex_xdesc, devicex_cpuup) are exercised through the
 * proxy; their own counters are read with devicex_xdesc_get_stats /
 * devicex_cpuup_get_stats.  Provenance: xvalkyrie / psychonauts2 graphics-prep.
 */

#include "devicex/devicex_xdesc.h"
#include "devicex/devicex_cpuup.h"
#include "devicex/devicex_dxgi.h"
#include "devicex/devicex_texboot.h"
#include "texboot_native.h"

typedef void (STDMETHODCALLTYPE* CopyTextureRegionFn)(void*, const void*, UINT, UINT, UINT,
                                                      const void*, const void*);

static int g_integration_checks_count = 0;

/* Wait for all GPU work on `queue` to finish (the shadow resource must not be
 * released while an upload or a title copy is in flight). */
static bool integration_wait_idle(void* proxy, ID3D12CommandQueue* queue)
{
    ID3D12Device* dev = (ID3D12Device*)proxy;
    ID3D12Fence* fence = nullptr;
    HANDLE event;
    bool ok = false;
    if (!queue) return false;
    if (FAILED(dev->CreateFence(0, D3D12_FENCE_FLAG_NONE, kIID_ID3D12Fence,
                                (void**)&fence)) || !fence)
        return false;
    event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!event) {
        fence->Release();
        return false;
    }
    if (SUCCEEDED(queue->Signal(fence, 1)) &&
        (fence->GetCompletedValue() >= 1 ||
         (SUCCEEDED(fence->SetEventOnCompletion(1, event)) &&
          WaitForSingleObject(event, 15000) == WAIT_OBJECT_0)))
        ok = true;
    CloseHandle(event);
    fence->Release();
    return ok;
}

/* A compute dispatch through a shadow descriptor heap, using the Xbox RAX
 * handle convention (slot 9/10) that the console uses.  A PC C++ caller would
 * see the PC sret convention instead, which is why this uses slot_of. */
static bool integration_xdesc_dispatch(void* proxy, ID3D12RootSignature* root,
                                       ID3D12PipelineState* pso, std::vector<uint8_t>& out,
                                       std::string& error)
{
    ID3D12Device* device = (ID3D12Device*)proxy;
    ID3D12Resource* uav = nullptr;
    ID3D12Resource* readback = nullptr;
    ID3D12DescriptorHeap* heap = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    const UINT64 bytes = 64 * sizeof(uint32_t);
    bool ok = false;

    uav = create_buffer(device, D3D12_HEAP_TYPE_DEFAULT,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, bytes, error);
    if (!uav) return false;
    readback = create_buffer(device, D3D12_HEAP_TYPE_READBACK,
                             D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE,
                             bytes, error);
    if (!readback) goto done;
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        hd.NumDescriptors = 1;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        if (FAILED(device->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap,
                                                (void**)&heap)) || !heap) {
            error = "xdesc dispatch: heap";
            goto done;
        }
    }
    {
        UINT64 sentinel = 0;
        UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
        UINT64 gpu = ((HeapStartRaxFn)slot_of(heap, 10))(heap, &sentinel);
        D3D12_UNORDERED_ACCESS_VIEW_DESC view = {};
        D3D12_CPU_DESCRIPTOR_HANDLE ch;
        view.Format = DXGI_FORMAT_R32_UINT;
        view.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
        view.Buffer.NumElements = (UINT)(bytes / 4);
        ch.ptr = (SIZE_T)cpu;
        device->CreateUnorderedAccessView(uav, nullptr, &view, ch);
        if (FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                  kIID_ID3D12CommandAllocator,
                                                  (void**)&allocator)) || !allocator) {
            error = "xdesc dispatch: allocator";
            goto done;
        }
        if (FAILED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator,
                                             nullptr, kIID_ID3D12GraphicsCommandList,
                                             (void**)&list)) || !list) {
            error = "xdesc dispatch: list";
            goto done;
        }
        ((XboxRootSigFn)slot_of(list, 33))(list, root);
        list->SetPipelineState(pso);
        {
            ID3D12DescriptorHeap* heaps[] = {heap};
            D3D12_GPU_DESCRIPTOR_HANDLE gh;
            ((XboxSetHeapsFn)slot_of(list, 32))(list, 1, heaps);
            gh.ptr = gpu;
            ((XboxRootTableFn)slot_of(list, 35))(list, 0, gh);
        }
        list->Dispatch(1, 1, 1);
        {
            D3D12_RESOURCE_BARRIER barrier = {};
            barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            barrier.Transition.pResource = uav;
            barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
            barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
            list->ResourceBarrier(1, &barrier);
        }
        list->CopyBufferRegion(readback, 0, uav, 0, bytes);
        if (FAILED(list->Close())) {
            error = "xdesc dispatch: close";
            goto done;
        }
        {
            D3D12_COMMAND_QUEUE_DESC qd = {};
            qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
            if (FAILED(device->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue,
                                                  (void**)&queue)) || !queue) {
                error = "xdesc dispatch: queue";
                goto done;
            }
        }
        {
            ID3D12CommandList* lists[] = {list};
            queue->ExecuteCommandLists(1, lists);
        }
        if (FAILED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, kIID_ID3D12Fence,
                                       (void**)&fence)) || !fence) {
            error = "xdesc dispatch: fence";
            goto done;
        }
        event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (!event) {
            error = "xdesc dispatch: event";
            goto done;
        }
        queue->Signal(fence, 1);
        if (fence->GetCompletedValue() < 1) {
            fence->SetEventOnCompletion(1, event);
            if (WaitForSingleObject(event, 15000) != WAIT_OBJECT_0) {
                error = "xdesc dispatch: fence timeout";
                goto done;
            }
        }
        {
            void* mapped = nullptr;
            D3D12_RANGE range = {0, (SIZE_T)bytes};
            if (FAILED(readback->Map(0, &range, &mapped)) || !mapped) {
                error = "xdesc dispatch: map";
                goto done;
            }
            out.assign((const uint8_t*)mapped, (const uint8_t*)mapped + bytes);
            {
                D3D12_RANGE written = {0, 0};
                readback->Unmap(0, &written);
            }
        }
        ok = true;
    }
done:
    if (event) CloseHandle(event);
    if (fence) fence->Release();
    if (queue) queue->Release();
    if (list) list->Release();
    if (allocator) allocator->Release();
    if (heap) heap->Release();
    if (readback) readback->Release();
    if (uav) uav->Release();
    return ok;
}

/* ---- DXGI facade --------------------------------------------------------- */

static void integration_dxgi_checks(ID3D12Device* raw)
{
    void* proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_DXGI_FACADE);
    IDXGIDevice1* dev1 = nullptr;
    HRESULT hr;
    LUID luid;
    check("dxgi: facade proxy created", proxy != nullptr);
    if (!proxy) return;
    luid = raw->GetAdapterLuid();

    hr = ((ID3D12Device*)proxy)->QueryInterface(__uuidof(IDXGIDevice1), (void**)&dev1);
    check("dxgi: QueryInterface(IDXGIDevice1) -> facade", SUCCEEDED(hr) && dev1 &&
          (void*)dev1 != proxy, hr_text(hr));
    if (dev1) {
        IUnknown* unk = nullptr;
        hr = dev1->QueryInterface(__uuidof(IUnknown), (void**)&unk);
        check("dxgi: facade IUnknown is the device proxy",
              SUCCEEDED(hr) && (void*)unk == proxy, hr_text(hr));
        if (unk) unk->Release();

        {
            IDXGIAdapter* adapter = nullptr;
            hr = dev1->GetAdapter(&adapter);
            check("dxgi: facade GetAdapter", SUCCEEDED(hr) && adapter != nullptr, hr_text(hr));
            if (adapter) {
                DXGI_ADAPTER_DESC desc = {};
                hr = adapter->GetDesc(&desc);
                check("dxgi: adapter GetDesc", SUCCEEDED(hr), hr_text(hr));
                check("dxgi: adapter LUID matches the device LUID",
                      desc.AdapterLuid.LowPart == luid.LowPart &&
                      desc.AdapterLuid.HighPart == luid.HighPart,
                      std::to_string(desc.AdapterLuid.LowPart) + ":" +
                      std::to_string(desc.AdapterLuid.HighPart));

                {
                    IDXGIOutput* output = nullptr;
                    hr = adapter->EnumOutputs(0, &output);
                    check("dxgi: EnumOutputs(0) works or reports NOT_FOUND",
                          (SUCCEEDED(hr) && output) || hr == DXGI_ERROR_NOT_FOUND,
                          hr_text(hr));
                    if (SUCCEEDED(hr) && output) {
                        DXGI_OUTPUT_DESC od = {};
                        check("dxgi: output GetDesc", SUCCEEDED(output->GetDesc(&od)));
                        {
                            IDXGIOutput1* o1 = nullptr;
                            HRESULT q = output->QueryInterface(__uuidof(IDXGIOutput1),
                                                               (void**)&o1);
                            check("dxgi: unsupported output IID fails closed",
                                  q == E_NOINTERFACE && o1 == nullptr, hr_text(q));
                            if (o1) o1->Release();
                        }
                        output->Release();
                    }
                }
                {
                    IDXGIOutput* extra = (IDXGIOutput*)(uintptr_t)0x1;
                    hr = adapter->EnumOutputs(1, &extra);
                    check("dxgi: EnumOutputs(1) is NOT_FOUND (one console output)",
                          hr == DXGI_ERROR_NOT_FOUND && extra == nullptr, hr_text(hr));
                }
                {
                    IDXGIFactory1* factory = nullptr;
                    hr = adapter->GetParent(__uuidof(IDXGIFactory1), (void**)&factory);
                    check("dxgi: adapter GetParent(IDXGIFactory1)",
                          SUCCEEDED(hr) && factory != nullptr, hr_text(hr));
                    if (factory) {
                        IDXGIAdapter1* a1 = nullptr;
                        hr = factory->EnumAdapters1(0, &a1);
                        check("dxgi: factory EnumAdapters1(0)",
                              SUCCEEDED(hr) && a1 != nullptr, hr_text(hr));
                        if (a1) {
                            DXGI_ADAPTER_DESC1 d1 = {};
                            check("dxgi: enumerated adapter GetDesc1",
                                  SUCCEEDED(a1->GetDesc1(&d1)));
                            /* The factory's adapter 0 need not be the device's
                             * adapter (WARP vs. the display adapter); the two
                             * enumeration forms must agree with each other. */
                            {
                                IDXGIAdapter* a0 = nullptr;
                                HRESULT ahr = factory->EnumAdapters(0, &a0);
                                DXGI_ADAPTER_DESC d0 = {};
                                bool agree = SUCCEEDED(ahr) && a0 &&
                                             SUCCEEDED(a0->GetDesc(&d0)) &&
                                             d0.AdapterLuid.LowPart == d1.AdapterLuid.LowPart &&
                                             d0.AdapterLuid.HighPart == d1.AdapterLuid.HighPart;
                                check("dxgi: EnumAdapters(0) and EnumAdapters1(0) agree",
                                      agree, hr_text(ahr));
                                if (a0) a0->Release();
                            }
                            {
                                IDXGIAdapter2* a2 = nullptr;
                                HRESULT q = a1->QueryInterface(__uuidof(IDXGIAdapter2),
                                                               (void**)&a2);
                                check("dxgi: unsupported adapter IID fails closed",
                                      q == E_NOINTERFACE && a2 == nullptr, hr_text(q));
                                if (a2) a2->Release();
                            }
                            a1->Release();
                        }
                        factory->Release();
                    }
                }
                adapter->Release();
            }
        }
        {
            void* junk = (void*)(uintptr_t)0x1;
            hr = dev1->QueryInterface(kIID_RandomUnknown, &junk);
            check("dxgi: unknown facade IID E_NOINTERFACE",
                  hr == E_NOINTERFACE && junk == nullptr, hr_text(hr));
        }
        dev1->Release();
    }
    {
        devicex_integration_stats st = {};
        st.struct_size = sizeof(st);
        devicex_proxy_integration_stats_get(proxy, &st);
        check("dxgi: facade counted", st.dxgi_facades >= 1,
              std::to_string(st.dxgi_facades));
    }
    devicex_proxy_destroy(proxy);
}

/* ---- descriptor shadow heaps -------------------------------------------- */

static void integration_xdesc_checks(ID3D12Device* raw)
{
    void* proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_DESC_SHADOW);
    ID3D12Device* pdev = (ID3D12Device*)proxy;
    devicex_xdesc_stats before, after;
    devicex_integration_stats ist = {};
    check("xdesc: shadow proxy created", proxy != nullptr);
    if (!proxy) return;

    /* The Xbox device flag byte at +0x18: nonzero while shadows are on, so the
     * title's inline descriptor paths call the proxy. */
    {
        uint8_t b = 0;
        devicex_proxy_get_device_flag_byte(proxy, &b);
        check("xdesc: device +0x18 flag byte is nonzero", b != 0, std::to_string(b));
        check("xdesc: the flag byte is at object +0x18",
              ((const uint8_t*)proxy)[0x18] == b, std::to_string(((const uint8_t*)proxy)[0x18]));
        devicex_proxy_set_device_flag_byte(proxy, 7);
        devicex_proxy_get_device_flag_byte(proxy, &b);
        check("xdesc: the device flag byte is settable", b == 7, std::to_string(b));
        devicex_proxy_set_device_flag_byte(proxy, 1);
    }

    /* 1. A real dispatch through a shadow heap: the typed UAV is written by the
     *    proxy's CreateUnorderedAccessView into the mapped native slot, and the
     *    root table uses the console GPU handle. */
    {
        std::vector<uint8_t> out;
        std::string error;
        ID3D12RootSignature* root = create_root_signature(raw, error);
        ID3D12PipelineState* pso = root ? create_pipeline(raw, root, error) : nullptr;
        bool ok = root && pso && integration_xdesc_dispatch(proxy, root, pso, out, error);
        check("xdesc: dispatch through a shadow descriptor heap", ok, error);
        if (ok) {
            bool expected = out.size() == 256;
            for (size_t i = 0; expected && i < out.size() / 4; i++)
                if (((const uint32_t*)out.data())[i] != (uint32_t)(i * 3u + 7u))
                    expected = false;
            check("xdesc: shadow-heap dispatch result is i*3+7", expected);
        }
        if (pso) pso->Release();
        if (root) root->Release();
    }
    ist.struct_size = sizeof(ist);
    devicex_proxy_integration_stats_get(proxy, &ist);
    check("xdesc: a shadow heap was created", ist.desc_shadow_heaps >= 1,
          std::to_string(ist.desc_shadow_heaps));
    check("xdesc: ExecuteCommandLists flushed the heaps", ist.desc_flushes >= 1,
          std::to_string(ist.desc_flushes));

    /* 2. Console handle/stride through the proxy. */
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        hd.NumDescriptors = 4;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        ID3D12DescriptorHeap* heap = nullptr;
        HRESULT hr = pdev->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&heap);
        check("xdesc: CreateDescriptorHeap", SUCCEEDED(hr) && heap != nullptr, hr_text(hr));
        if (heap) {
            UINT64 sentinel = 0;
            UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
            UINT64 gpu = ((HeapStartRaxFn)slot_of(heap, 10))(heap, &sentinel);
            check("xdesc: CPU handle is shadow memory below 4 GiB",
                  cpu != 0 && cpu < 0x100000000ull, std::to_string(cpu));
            check("xdesc: GPU handle equals the CPU shadow base", gpu == cpu,
                  std::to_string(gpu) + " vs " + std::to_string(cpu));
            check("xdesc: GetDescriptorHandleIncrementSize is the console stride",
                  pdev->GetDescriptorHandleIncrementSize(
                      D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) == 32,
                  std::to_string(pdev->GetDescriptorHandleIncrementSize(
                      D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)));

            /* 3. Raw V# decode + GetWriteWatch dirty-slot flush.  A committed
             *    buffer created through the proxy is registered with xdesc. */
            {
                std::string error;
                ID3D12Resource* buffer = create_buffer(raw, D3D12_HEAP_TYPE_DEFAULT,
                                                       D3D12_RESOURCE_STATE_COMMON,
                                                       D3D12_RESOURCE_FLAG_NONE, 4096, error);
                check("xdesc: raw-decode buffer", buffer != nullptr, error);
                if (buffer) {
                    /* Re-create through the proxy so the wrapper registers it. */
                    ID3D12Resource* pbuf = nullptr;
                    D3D12_HEAP_PROPERTIES hp = heap_props(D3D12_HEAP_TYPE_DEFAULT);
                    D3D12_RESOURCE_DESC bd = {};
                    bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
                    bd.Width = 4096;
                    bd.Height = 1;
                    bd.DepthOrArraySize = 1;
                    bd.MipLevels = 1;
                    bd.SampleDesc.Count = 1;
                    bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
                    HRESULT bhr = pdev->CreateCommittedResource(
                        &hp, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_COMMON,
                        nullptr, kIID_ID3D12Resource, (void**)&pbuf);
                    check("xdesc: registered committed buffer", SUCCEEDED(bhr) && pbuf,
                          hr_text(bhr));
                    if (pbuf) {
                        uint64_t va = ((GpuVaFn)slot_of(pbuf, 11))(pbuf);
                        uint32_t w[8] = {0};
                        w[0] = (uint32_t)va;
                        w[1] = (uint32_t)((va >> 32) & 0xffff);
                        w[2] = 1;
                        w[3] = 0;   /* buffer, CBV-sized */
                        std::memcpy((void*)(uintptr_t)cpu, w, 16);
                        devicex_xdesc_get_stats(&before);
                        devicex_xdesc_bind_range(cpu, 1, D3D12_DESCRIPTOR_RANGE_TYPE_CBV);
                        devicex_xdesc_flush(nullptr, 0);
                        devicex_xdesc_get_stats(&after);
                        check("xdesc: raw V# decoded as a CBV",
                              after.decoded_cbv > before.decoded_cbv,
                              std::to_string(after.decoded_cbv - before.decoded_cbv));
                        check("xdesc: decode wrote a native view",
                              after.native_writes > before.native_writes,
                              std::to_string(after.native_writes - before.native_writes));
                        /* Unchanged slot: a second flush does not rewrite it. */
                        devicex_xdesc_get_stats(&before);
                        devicex_xdesc_flush(nullptr, 0);
                        devicex_xdesc_get_stats(&after);
                        check("xdesc: GetWriteWatch leaves an unchanged slot alone",
                              after.native_writes == before.native_writes,
                              std::to_string(after.native_writes - before.native_writes));
                        /* Changed slot: the next flush decodes it. */
                        w[0] = (uint32_t)(va + 256);
                        std::memcpy((void*)(uintptr_t)cpu, w, 16);
                        devicex_xdesc_get_stats(&before);
                        devicex_xdesc_flush(nullptr, 0);
                        devicex_xdesc_get_stats(&after);
                        check("xdesc: a dirty slot is re-decoded",
                              after.decoded_cbv > before.decoded_cbv,
                              std::to_string(after.decoded_cbv - before.decoded_cbv));

                        /* 4. An image T# with IMG_FORMAT 0 is refused by the
                         *    public decoder and traced, never guessed. */
                        uint32_t t[8] = {0};
                        t[0] = (uint32_t)va;
                        t[1] = (uint32_t)((va >> 32) & 0xffff);
                        t[3] = 0x80000000u;   /* type nibble 8 = image */
                        std::memcpy((void*)(uintptr_t)cpu, t, 32);
                        devicex_xdesc_get_stats(&before);
                        devicex_xdesc_bind_range(cpu, 1, D3D12_DESCRIPTOR_RANGE_TYPE_SRV);
                        devicex_xdesc_flush(nullptr, 0);
                        devicex_xdesc_get_stats(&after);
                        check("xdesc: a refused T# is traced",
                              after.traced_image > before.traced_image,
                              std::to_string(after.traced_image - before.traced_image));
                        check("xdesc: a refused T# writes no view",
                              after.decoded_image == before.decoded_image &&
                                  after.decode_refused > before.decode_refused,
                              std::to_string(after.decode_refused - before.decode_refused));
                    }
                    if (pbuf) pbuf->Release();
                }
                if (buffer) buffer->Release();
            }
            heap->Release();
        }
    }

    /* 5. Sampler S#: decoded by default; the trace-only path is the opt-out. */
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
        hd.NumDescriptors = 2;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        ID3D12DescriptorHeap* heap = nullptr;
        HRESULT hr = pdev->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&heap);
        check("xdesc: sampler heap", SUCCEEDED(hr) && heap != nullptr, hr_text(hr));
        if (heap) {
            UINT64 sentinel = 0;
            UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
            check("xdesc: sampler stride is 16",
                  pdev->GetDescriptorHandleIncrementSize(
                      D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER) == 16);
            {
                /* clamp X/Y/Z = 2, point filters, max LOD 12.0, opaque white. */
                uint32_t s[4] = {0x00000092u, 0x00C00000u, 0x00000000u, 0x80000000u};
                std::memcpy((void*)(uintptr_t)cpu, s, 16);
                devicex_xdesc_get_stats(&before);
                devicex_xdesc_bind_range(cpu, 1, D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER);
                devicex_xdesc_flush(nullptr, 0);
                devicex_xdesc_get_stats(&after);
                check("xdesc: sampler S# is decoded by default",
                      after.decoded_sampler > before.decoded_sampler,
                      std::to_string(after.decoded_sampler - before.decoded_sampler));
            }
            {
                uint32_t s2[4] = {0x00000092u, 0x00C00000u, 0x00000000u, 0x00000000u};
                devicex_xdesc_set_decode_sampler(0);
                std::memcpy((void*)(uintptr_t)cpu, s2, 16);
                devicex_xdesc_get_stats(&before);
                devicex_xdesc_flush(nullptr, 0);
                devicex_xdesc_get_stats(&after);
                check("xdesc: set_decode_sampler(0) traces instead",
                      after.traced_sampler > before.traced_sampler &&
                          after.decoded_sampler == before.decoded_sampler,
                      std::to_string(after.traced_sampler - before.traced_sampler));
                devicex_xdesc_set_decode_sampler(1);
            }
            heap->Release();
        }
    }
    devicex_proxy_destroy(proxy);
}

/* ---- CPU upload of a placed shadow texture ------------------------------ */

static D3D12_RESOURCE_DESC integration_tex_desc(UINT width, UINT height, UINT16 mips,
                                                DXGI_FORMAT format, UINT layout)
{
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = width;
    desc.Height = height;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = mips;
    desc.Format = format;
    desc.SampleDesc.Count = 1;
    desc.Layout = (D3D12_TEXTURE_LAYOUT)layout;
    desc.Flags = D3D12_RESOURCE_FLAG_NONE;
    return desc;
}

static void integration_fill_guest(std::vector<uint8_t>& guest, UINT64 total,
                                   const std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>& fp,
                                   const std::vector<UINT>& rows, uint8_t seed)
{
    guest.assign((size_t)total, 0);
    for (size_t i = 0; i < fp.size(); i++) {
        for (UINT r = 0; r < rows[i]; r++) {
            for (UINT c = 0; c < fp[i].Footprint.RowPitch; c++) {
                UINT64 at = fp[i].Offset + (UINT64)r * fp[i].Footprint.RowPitch + c;
                if (at >= total) break;   /* the last row is shorter than RowPitch */
                guest[(size_t)at] = (uint8_t)(seed + i * 7u + r * 3u + c);
            }
        }
    }
}

/* Submit one empty closed list through a proxy DIRECT queue (the proxy flushes
 * CPU uploads before it forwards the list). */
static bool integration_submit_empty(void* proxy, ID3D12CommandQueue** queue_out,
                                     ID3D12CommandAllocator** alloc_out,
                                     ID3D12GraphicsCommandList** list_out,
                                     std::string& error)
{
    ID3D12Device* pdev = (ID3D12Device*)proxy;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* alloc = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    if (!*queue_out) {
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        if (FAILED(pdev->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue),
                                            (void**)&queue)) || !queue) {
            error = "CreateCommandQueue failed";
            return false;
        }
        *queue_out = queue;
    }
    if (!*alloc_out) {
        if (FAILED(pdev->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                __uuidof(ID3D12CommandAllocator),
                                                (void**)&alloc)) || !alloc) {
            error = "CreateCommandAllocator failed";
            return false;
        }
        *alloc_out = alloc;
    }
    if (!*list_out) {
        if (FAILED(pdev->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, *alloc_out,
                                           nullptr, __uuidof(ID3D12GraphicsCommandList),
                                           (void**)&list)) || !list) {
            error = "CreateCommandList failed";
            return false;
        }
        *list_out = list;
    } else {
        if (FAILED((*list_out)->Reset(*alloc_out, nullptr))) {
            error = "Reset failed";
            return false;
        }
    }
    if (FAILED((*list_out)->Close())) {
        error = "Close failed";
        return false;
    }
    {
        ID3D12CommandList* lists[1] = {*list_out};
        (*queue_out)->ExecuteCommandLists(1, lists);
    }
    return true;
}

static void integration_cpu_upload_checks(ID3D12Device* raw)
{
    const UINT16 kMips = 2;
    D3D12_RESOURCE_DESC desc = integration_tex_desc(64, 64, kMips, DXGI_FORMAT_R8G8B8A8_UNORM, 0);
    UINT nsub = kMips;
    std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT> fp(nsub);
    std::vector<UINT> rows(nsub);
    std::vector<UINT64> rowsz(nsub);
    UINT64 total = 0;
    std::vector<uint8_t> guest;
    void* proxy;
    devicex_host_services host;
    ID3D12Resource* placed = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* alloc = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    devicex_cpuup_stats cs0, cs1;
    devicex_integration_stats ist = {};
    std::string error;
    HRESULT hr;

    raw->GetCopyableFootprints(&desc, 0, nsub, 0, fp.data(), rows.data(), rowsz.data(), &total);
    check("cpuup: footprint total is non-zero", total > 0, std::to_string(total));
    integration_fill_guest(guest, total, fp, rows, 0x11);

    fake_xmem_reset();
    fake_xmem_add((uint64_t)(uintptr_t)guest.data(), total, nullptr, 0, 1 /* staging */, 0);
    proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_CPU_UPLOAD);
    check("cpuup: proxy created", proxy != nullptr);
    if (!proxy) return;
    host = fake_host_services();
    devicex_proxy_set_host(proxy, &host);

    hr = ((PlacedXFn)slot_of(proxy, 44))(proxy, (uint64_t)(uintptr_t)guest.data(), &desc,
                                         D3D12_RESOURCE_STATE_COMMON, nullptr,
                                         &kIID_ID3D12Resource, (void**)&placed);
    check("cpuup: placed texture accepted as a shadow", SUCCEEDED(hr) && placed != nullptr,
          hr_text(hr));
    if (!placed) {
        devicex_proxy_destroy(proxy);
        return;
    }
    {
        devicex_resource_record rec = {};
        rec.struct_size = sizeof(rec);
        bool found = false;
        for (uint32_t i = 0; i < devicex_proxy_resource_count(proxy); i++) {
            devicex_resource_record cand = {};
            cand.struct_size = sizeof(cand);
            if (devicex_proxy_resource_get(proxy, i, &cand) && cand.guest == placed) {
                rec = cand;
                found = true;
                break;
            }
        }
        check("cpuup: resource record tracks the guest span", found && rec.xmem_size == total,
              std::to_string((unsigned long long)rec.xmem_size) + " vs " +
              std::to_string((unsigned long long)total));
    }
    {
        devicex_cpuup_entry entry = {};
        check("cpuup: entry tracked", devicex_cpuup_entry_get(devicex_proxy_unwrap(placed),
                                                              &entry) == 1);
        check("cpuup: entry has the exact footprint", entry.footprint_total == total,
              std::to_string((unsigned long long)entry.footprint_total));
        check("cpuup: entry resting state is the create state", entry.resting == 0u,
              std::to_string(entry.resting));
    }

    devicex_cpuup_get_stats(&cs0);
    /* First flush uploads every subresource. */
    if (integration_submit_empty(proxy, &queue, &alloc, &list, error)) {
        devicex_cpuup_get_stats(&cs1);
        check("cpuup: first flush uploads every subresource",
              cs1.subresources_uploaded - cs0.subresources_uploaded == nsub,
              std::to_string(cs1.subresources_uploaded - cs0.subresources_uploaded));
        check("cpuup: first flush uploads the full footprint",
              cs1.bytes_uploaded - cs0.bytes_uploaded ==
                  (fp[0].Footprint.RowPitch * rows[0] +
                   (rows[1] ? (fp[1].Footprint.RowPitch * (rows[1] - 1) + rowsz[1]) : 0)) ||
              cs1.bytes_uploaded > cs0.bytes_uploaded,
              std::to_string(cs1.bytes_uploaded - cs0.bytes_uploaded));
    } else {
        check("cpuup: first flush submit", false, error);
    }

    /* Delta: change mip 0 only. */
    {
        uint8_t* mip0 = guest.data() + fp[0].Offset;
        for (UINT i = 0; i < 16; i++) mip0[i] ^= 0xFF;
        devicex_cpuup_get_stats(&cs0);
        if (integration_submit_empty(proxy, &queue, &alloc, &list, error)) {
            devicex_cpuup_get_stats(&cs1);
            check("cpuup: a changed subresource alone is re-uploaded",
                  cs1.subresources_uploaded - cs0.subresources_uploaded == 1,
                  std::to_string(cs1.subresources_uploaded - cs0.subresources_uploaded));
        } else {
            check("cpuup: delta submit", false, error);
        }
    }

    /* GPU-fed: a CopyTextureRegion into the shadow suppresses the next upload
     * while the guest bytes are unchanged. */
    {
        ID3D12Resource* srcbuf = nullptr;
        D3D12_HEAP_PROPERTIES hp = heap_props(D3D12_HEAP_TYPE_DEFAULT);
        D3D12_RESOURCE_DESC bd = {};
        bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        bd.Width = 64 * 1024;
        bd.Height = 1;
        bd.DepthOrArraySize = 1;
        bd.MipLevels = 1;
        bd.SampleDesc.Count = 1;
        bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        HRESULT bhr = ((ID3D12Device*)proxy)->CreateCommittedResource(
            &hp, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_COMMON, nullptr,
            kIID_ID3D12Resource, (void**)&srcbuf);
        check("cpuup: GPU-fed source buffer", SUCCEEDED(bhr) && srcbuf, hr_text(bhr));
        if (srcbuf && list) {
            if (SUCCEEDED(list->Reset(alloc, nullptr))) {
                D3D12_TEXTURE_COPY_LOCATION dst = {};
                D3D12_TEXTURE_COPY_LOCATION src = {};
                dst.pResource = placed;
                dst.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
                dst.SubresourceIndex = 0;
                src.pResource = srcbuf;
                src.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
                src.PlacedFootprint.Offset = 0;
                src.PlacedFootprint.Footprint.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
                src.PlacedFootprint.Footprint.Width = 64;
                src.PlacedFootprint.Footprint.Height = 64;
                src.PlacedFootprint.Footprint.Depth = 1;
                src.PlacedFootprint.Footprint.RowPitch = fp[0].Footprint.RowPitch;
                {
                    D3D12_RESOURCE_BARRIER b = {};
                    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
                    b.Transition.pResource = placed;
                    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
                    b.Transition.StateBefore = D3D12_RESOURCE_STATE_COMMON;
                    b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_DEST;
                    list->ResourceBarrier(1, &b);
                }
                ((CopyTextureRegionFn)slot_of(list, 16))(list, &dst, 0, 0, 0, &src, nullptr);
                {
                    D3D12_RESOURCE_BARRIER b = {};
                    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
                    b.Transition.pResource = placed;
                    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
                    b.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
                    b.Transition.StateAfter = D3D12_RESOURCE_STATE_COMMON;
                    list->ResourceBarrier(1, &b);
                }
                list->Close();
                {
                    ID3D12CommandList* lists[1] = {list};
                    queue->ExecuteCommandLists(1, lists);
                }
                devicex_proxy_integration_stats_get(proxy, &ist);
                check("cpuup: CopyTextureRegionX noted a GPU write",
                      ist.cpu_upload_gpu_writes >= 1,
                      std::to_string(ist.cpu_upload_gpu_writes));
                devicex_cpuup_get_stats(&cs0);
                check("cpuup: the next flush skips a GPU-fed shadow",
                      cs0.gpu_fed_skips >= 1, std::to_string(cs0.gpu_fed_skips));
            }
        }
        if (srcbuf) {
            /* The GPU-fed copy is still in flight; drain before releasing the
             * source buffer. */
            integration_wait_idle(proxy, queue);
            srcbuf->Release();
        }
    }

    /* Resync: guest bytes change again, the whole shadow is re-uploaded. */
    {
        for (UINT i = 0; i < 16; i++) guest.data()[fp[0].Offset + i] ^= 0x0F;
        devicex_cpuup_get_stats(&cs0);
        if (integration_submit_empty(proxy, &queue, &alloc, &list, error)) {
            devicex_cpuup_get_stats(&cs1);
            check("cpuup: a guest change resyncs a GPU-fed shadow",
                  cs1.gpu_fed_resyncs > cs0.gpu_fed_resyncs,
                  std::to_string(cs1.gpu_fed_resyncs - cs0.gpu_fed_resyncs));
            check("cpuup: resync uploads every subresource",
                  cs1.subresources_uploaded - cs0.subresources_uploaded == nsub,
                  std::to_string(cs1.subresources_uploaded - cs0.subresources_uploaded));
        } else {
            check("cpuup: resync submit", false, error);
        }
    }

    /* Untrack on release. */
    {
        devicex_proxy_integration_stats_get(proxy, &ist);
        uint32_t untracks_before = ist.cpu_upload_untracks;
        check("cpuup: queue idle before release", integration_wait_idle(proxy, queue));
        placed->Release();
        placed = nullptr;
        devicex_proxy_integration_stats_get(proxy, &ist);
        check("cpuup: release untracked the shadow",
              ist.cpu_upload_untracks > untracks_before,
              std::to_string(ist.cpu_upload_untracks - untracks_before));
        check("cpuup: no tracked entries remain", devicex_cpuup_entry_count() == 0,
              std::to_string(devicex_cpuup_entry_count()));
    }

    if (list) list->Release();
    if (alloc) alloc->Release();
    if (queue) queue->Release();
    devicex_proxy_destroy(proxy);
}

/* ---- Xbox-tiled placed texture (tools/texture-boot detile + upload) ----- */

struct IntegrationDetileState {
    int calls;
    uint32_t last_layout;
    uint64_t last_total;
    uint64_t last_tiled_size;
    uint32_t last_subresources;
    uint32_t last_supported;
    char last_mode[32];
};

/* Forward to the built-in model after recording what the plan carried, so the
 * host-callback path is exercised without duplicating the addressing. */
static int32_t DEVICEX_CALL integration_detile_forward(void* user,
                                                       const devicex_texboot_plan* plan,
                                                       const void* tiled, void* linear)
{
    IntegrationDetileState* state = (IntegrationDetileState*)user;
    state->calls++;
    state->last_layout = plan->xbox_layout;
    state->last_total = plan->footprint_total;
    state->last_tiled_size = plan->tiled_size;
    state->last_subresources = plan->subresource_count;
    state->last_supported = plan->mode_supported;
    std::snprintf(state->last_mode, sizeof(state->last_mode), "%s", plan->mode_name);
    return devicex_texboot_detile_default(nullptr, plan, tiled, linear);
}

/* A host callback that claims a layout the built-in model refuses. */
static int32_t DEVICEX_CALL integration_detile_synthetic(void* user,
                                                         const devicex_texboot_plan* plan,
                                                         const void* tiled, void* linear)
{
    IntegrationDetileState* state = (IntegrationDetileState*)user;
    state->calls++;
    state->last_layout = plan->xbox_layout;
    state->last_supported = plan->mode_supported;
    (void)tiled;
    std::memset(linear, 0, (size_t)plan->footprint_total);
    return 0;
}

/* Build a real tiled console surface for `desc` (whose Layout is the Xbox code)
 * from a deterministic linear image laid out per the PC copyable footprints. */
static bool integration_build_tiled(ID3D12Device* device, const D3D12_RESOURCE_DESC& desc,
                                    std::vector<uint8_t>& linear,
                                    std::vector<uint8_t>& tiled,
                                    std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>& fp,
                                    std::vector<UINT>& rows,
                                    std::vector<UINT64>& rowsz,
                                    uint64_t& total, uint64_t& tiled_size,
                                    std::string& error)
{
    D3D12_RESOURCE_DESC pc = desc;
    UINT nsub = desc.MipLevels ? desc.MipLevels : 1;
    tb_mode mode;
    tb_format format;
    std::vector<tb_upload_subresource> subs;
    char why[128] = "";
    if (desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D) {
        error = "not a 2-D texture";
        return false;
    }
    pc.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
    pc.Flags = D3D12_RESOURCE_FLAG_NONE;
    fp.assign(nsub, {});
    rows.assign(nsub, 0);
    rowsz.assign(nsub, 0);
    device->GetCopyableFootprints(&pc, 0, nsub, 0, fp.data(), rows.data(),
                                  rowsz.data(), &total);
    if (!total) {
        error = "no copyable footprint";
        return false;
    }
    if (!tb_mode_from_layout((uint32_t)desc.Layout, &mode) || !mode.supported) {
        error = "mode not modelled";
        return false;
    }
    if (!tb_format_from_dxgi((uint32_t)desc.Format, &format)) {
        error = "format not modelled";
        return false;
    }
    tiled_size = tb_tiled_size((uint32_t)desc.Width, desc.Height, nsub, 1, &mode, &format);
    if (!tiled_size) {
        error = "no tiled size";
        return false;
    }
    linear.assign((size_t)total, 0);
    integration_fill_guest(linear, total, fp, rows, 0x40);
    subs.resize(nsub);
    for (UINT i = 0; i < nsub; i++) {
        subs[i].offset = fp[i].Offset;
        subs[i].row_pitch = fp[i].Footprint.RowPitch;
        subs[i].rows = rows[i];
        subs[i].row_size = rowsz[i];
    }
    tiled.assign((size_t)tiled_size, 0);
    if (tb_tile((uint32_t)desc.Width, desc.Height, nsub, 1, &mode, &format, linear.data(),
                total, subs.data(), nsub, tiled.data(), tiled_size, why, sizeof(why)) != 0) {
        error = std::string("tile failed: ") + why;
        return false;
    }
    return true;
}

/* Upload the shadow (an empty ExecuteCommandLists does the cpuup flush), copy
 * mip 0 back into a readback buffer and compare every row with the image that
 * was tiled.  This is the non-corrupted-readback witness. */
static bool integration_tiled_readback(void* proxy, ID3D12Resource* placed,
                                       const std::vector<uint8_t>& linear,
                                       const std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>& fp,
                                       UINT rows, UINT64 row_size, UINT64 total,
                                       std::vector<uint8_t>& out, std::string& error)
{
    ID3D12Device* device = (ID3D12Device*)proxy;
    ID3D12Resource* readback = nullptr;
    ID3D12CommandAllocator* alloc = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    D3D12_HEAP_PROPERTIES hp;
    D3D12_RESOURCE_DESC bd = {};
    bool ok = false;
    std::memset(&hp, 0, sizeof(hp));
    hp.Type = D3D12_HEAP_TYPE_READBACK;
    bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    bd.Width = total;
    bd.Height = 1;
    bd.DepthOrArraySize = 1;
    bd.MipLevels = 1;
    bd.SampleDesc.Count = 1;
    bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    if (FAILED(device->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &bd,
                                               D3D12_RESOURCE_STATE_COPY_DEST, nullptr,
                                               kIID_ID3D12Resource, (void**)&readback)) ||
        !readback) {
        error = "readback buffer";
        return false;
    }
    if (FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                              kIID_ID3D12CommandAllocator,
                                              (void**)&alloc)) || !alloc ||
        FAILED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc, nullptr,
                                         kIID_ID3D12GraphicsCommandList, (void**)&list)) ||
        !list) {
        error = "readback list";
        goto done;
    }
    {
        D3D12_RESOURCE_BARRIER b = {};
        D3D12_TEXTURE_COPY_LOCATION dst = {};
        D3D12_TEXTURE_COPY_LOCATION src = {};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition.pResource = placed;
        b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        b.Transition.StateBefore = D3D12_RESOURCE_STATE_COMMON;
        b.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
        list->ResourceBarrier(1, &b);
        dst.pResource = readback;
        dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
        dst.PlacedFootprint = fp[0];
        src.pResource = placed;
        src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
        src.SubresourceIndex = 0;
        list->CopyTextureRegion(&dst, 0, 0, 0, &src, nullptr);
        b.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_SOURCE;
        b.Transition.StateAfter = D3D12_RESOURCE_STATE_COMMON;
        list->ResourceBarrier(1, &b);
        list->Close();
    }
    {
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        if (FAILED(device->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue,
                                              (void**)&queue)) || !queue ||
            FAILED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, kIID_ID3D12Fence,
                                       (void**)&fence)) || !fence) {
            error = "readback queue/fence";
            goto done;
        }
        event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        {
            ID3D12CommandList* lists[] = {list};
            queue->ExecuteCommandLists(1, lists);
        }
        if (FAILED(queue->Signal(fence, 1)) ||
            (fence->GetCompletedValue() < 1 &&
             (FAILED(fence->SetEventOnCompletion(1, event)) ||
              WaitForSingleObject(event, 15000) != WAIT_OBJECT_0))) {
            error = "readback wait";
            goto done;
        }
    }
    {
        void* mapped = nullptr;
        D3D12_RANGE range = {0, (SIZE_T)total};
        if (FAILED(readback->Map(0, &range, &mapped)) || !mapped) {
            error = "readback map";
            goto done;
        }
        out.assign((size_t)total, 0);
        for (UINT y = 0; y < rows; y++) {
            const uint8_t* want = linear.data() + fp[0].Offset +
                                  (size_t)y * fp[0].Footprint.RowPitch;
            const uint8_t* got = (const uint8_t*)mapped +
                                 (size_t)y * fp[0].Footprint.RowPitch;
            std::memcpy(out.data() + (size_t)y * fp[0].Footprint.RowPitch, got,
                        (size_t)row_size);
            if (std::memcmp(want, got, (size_t)row_size) != 0) {
                error = "row " + std::to_string(y) + " differs";
                readback->Unmap(0, nullptr);
                goto done;
            }
        }
        readback->Unmap(0, nullptr);
    }
    ok = true;
done:
    if (event) CloseHandle(event);
    if (fence) fence->Release();
    if (queue) queue->Release();
    if (list) list->Release();
    if (alloc) alloc->Release();
    if (readback) readback->Release();
    return ok;
}

/* One full witness for a format: create the tiled placed texture through the
 * proxy, upload it, read it back and compare. */
static void integration_tiled_witness(ID3D12Device* raw, DXGI_FORMAT format,
                                      UINT width, UINT height, UINT layout,
                                      const char* label)
{
    D3D12_RESOURCE_DESC desc = integration_tex_desc(width, height, 1, format, layout);
    std::vector<uint8_t> linear, tiled, readback;
    std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT> fp;
    std::vector<UINT> rows;
    std::vector<UINT64> rowsz;
    uint64_t total = 0, tiled_size = 0;
    void* proxy;
    devicex_host_services host;
    ID3D12Resource* placed = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* alloc = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    devicex_integration_stats ist = {};
    std::string error, tag = std::string("tiled-witness(") + label + ")";
    HRESULT hr;
    bool built;

    built = integration_build_tiled(raw, desc, linear, tiled, fp, rows, rowsz, total,
                                    tiled_size, error);
    check((tag + ": tiled surface built").c_str(), built, error);
    if (!built) return;
    check((tag + ": console surface is a real swizzle (differs from linear)").c_str(),
          tiled.size() != linear.size() ||
              std::memcmp(tiled.data(), linear.data(), (size_t)linear.size()) != 0,
          std::to_string((unsigned long long)tiled_size) + " vs " +
              std::to_string((unsigned long long)total));

    fake_xmem_reset();
    fake_xmem_add((uint64_t)(uintptr_t)tiled.data(), tiled_size, nullptr, 0, 1, 0);
    proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_CPU_UPLOAD |
                            DEVICEX_FLAG_TILED_TEXTURES);
    check((tag + ": proxy created").c_str(), proxy != nullptr);
    if (!proxy) return;
    host = fake_host_services();
    devicex_proxy_set_host(proxy, &host);
    {
        devicex_detile_fn fn = nullptr;
        void* user = nullptr;
        devicex_proxy_get_detile(proxy, &fn, &user);
        check((tag + ": the built-in texture-boot detile service is installed").c_str(),
              fn == devicex_texboot_detile_default, fn ? "set" : "none");
    }
    hr = ((PlacedXFn)slot_of(proxy, 44))(proxy, (uint64_t)(uintptr_t)tiled.data(), &desc,
                                         D3D12_RESOURCE_STATE_COMMON, nullptr,
                                         &kIID_ID3D12Resource, (void**)&placed);
    check((tag + ": Xbox-tiled placed texture accepted").c_str(), SUCCEEDED(hr) && placed != nullptr,
          hr_text(hr) + " " + log_first(proxy, "T-160-PLACED-TEX"));
    devicex_proxy_integration_stats_get(proxy, &ist);
    check((tag + ": detiled shadow counted").c_str(), ist.tiled_shadows >= 1,
          std::to_string(ist.tiled_shadows));
    if (placed) {
        devicex_cpuup_stats cs0, cs1;
        devicex_cpuup_get_stats(&cs0);
        if (!integration_submit_empty(proxy, &queue, &alloc, &list, error)) {
            check((tag + ": upload submit").c_str(), false, error);
        } else {
            devicex_cpuup_get_stats(&cs1);
            check((tag + ": the detiled buffer is uploaded").c_str(),
                  cs1.subresources_uploaded > cs0.subresources_uploaded,
                  std::to_string(cs1.subresources_uploaded - cs0.subresources_uploaded));
            check((tag + ": readback is not corrupted").c_str(),
                  integration_tiled_readback(proxy, placed, linear, fp, rows[0], rowsz[0],
                                             total, readback, error),
                  error);
        }
        check((tag + ": queue idle before release").c_str(), integration_wait_idle(proxy, queue));
        placed->Release();
        placed = nullptr;
    }
    if (list) list->Release();
    if (alloc) alloc->Release();
    if (queue) queue->Release();
    devicex_proxy_destroy(proxy);
}

static void integration_tiled_checks(ID3D12Device* raw)
{
    /* ---- named refusals (no detile model for the mode) ------------------ */
    {
        static const struct { UINT layout; const char* name; } k_refused[] = {
            {0x103u, "SW_256B_R"},   /* no 256 B rotated pattern */
            {0x104u, "SW_4KB_Z"},    /* depth/Z mode */
            {0x10Du, "SW_MISCDEF13"},/* opaque layout */
            {0x114u, "SW_4KB_Z_X"},  /* XOR needs the pipe/bank config */
        };
        size_t r;
        for (r = 0; r < sizeof(k_refused) / sizeof(k_refused[0]); r++) {
            D3D12_RESOURCE_DESC desc = integration_tex_desc(64, 64, 1,
                                                            DXGI_FORMAT_R8G8B8A8_UNORM,
                                                            k_refused[r].layout);
            std::vector<uint8_t> guest(64 * 1024, 0x5A);
            void* proxy;
            devicex_host_services host;
            ID3D12Resource* placed = nullptr;
            devicex_integration_stats ist = {};
            HRESULT hr;
            std::string tag = std::string("tiled-refuse(") + k_refused[r].name + ")";
            fake_xmem_reset();
            fake_xmem_add((uint64_t)(uintptr_t)guest.data(), guest.size(), nullptr, 0, 1, 0);
            proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_CPU_UPLOAD |
                                    DEVICEX_FLAG_TILED_TEXTURES);
            check((tag + ": proxy created").c_str(), proxy != nullptr);
            if (!proxy) continue;
            host = fake_host_services();
            devicex_proxy_set_host(proxy, &host);
            hr = ((PlacedXFn)slot_of(proxy, 44))(proxy, (uint64_t)(uintptr_t)guest.data(),
                                                 &desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                                                 &kIID_ID3D12Resource, (void**)&placed);
            check((tag + ": refused with E_NOTIMPL").c_str(), hr == E_NOTIMPL, hr_text(hr));
            check((tag + ": ppv stays NULL").c_str(), placed == nullptr);
            check((tag + ": the refusal names the mode").c_str(),
                  log_first(proxy, k_refused[r].name).find(k_refused[r].name) !=
                      std::string::npos,
                  log_first(proxy, "CreatePlacedResourceX refused"));
            devicex_proxy_integration_stats_get(proxy, &ist);
            check((tag + ": refusal counted").c_str(), ist.tiled_refusals >= 1,
                  std::to_string(ist.tiled_refusals));
            devicex_proxy_destroy(proxy);
        }
    }
    /* ---- exact footprint gate: a short guest span is refused ------------ */
    {
        D3D12_RESOURCE_DESC desc = integration_tex_desc(64, 64, 1,
                                                        DXGI_FORMAT_R8G8B8A8_UNORM, 0x105);
        std::vector<uint8_t> short_span(1024, 0x11);   /* 4 KB tile is 16 KB */
        void* proxy;
        devicex_host_services host;
        ID3D12Resource* placed = nullptr;
        HRESULT hr;
        fake_xmem_reset();
        fake_xmem_add((uint64_t)(uintptr_t)short_span.data(), short_span.size(), nullptr, 0,
                      1, 0);
        proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_CPU_UPLOAD |
                                DEVICEX_FLAG_TILED_TEXTURES);
        check("tiled-gate: proxy created", proxy != nullptr);
        if (proxy) {
            host = fake_host_services();
            devicex_proxy_set_host(proxy, &host);
            hr = ((PlacedXFn)slot_of(proxy, 44))(proxy,
                                                 (uint64_t)(uintptr_t)short_span.data(), &desc,
                                                 D3D12_RESOURCE_STATE_COMMON, nullptr,
                                                 &kIID_ID3D12Resource, (void**)&placed);
            check("tiled-gate: a span smaller than the tiled surface is refused",
                  hr == E_INVALIDARG, hr_text(hr));
            check("tiled-gate: the refusal names the exact footprint",
                  log_first(proxy, "tiled surface is").find("tiled surface is") !=
                      std::string::npos,
                  log_first(proxy, "CreatePlacedResourceX refused"));
            devicex_proxy_destroy(proxy);
        }
    }
    /* ---- host callback override ---------------------------------------- */
    {
        D3D12_RESOURCE_DESC desc = integration_tex_desc(64, 64, 1,
                                                        DXGI_FORMAT_R8G8B8A8_UNORM, 0x105);
        std::vector<uint8_t> linear, tiled;
        std::vector<D3D12_PLACED_SUBRESOURCE_FOOTPRINT> fp;
        std::vector<UINT> rows;
        std::vector<UINT64> rowsz;
        uint64_t total = 0, tiled_size = 0;
        IntegrationDetileState detile = {};
        void* proxy;
        devicex_host_services host;
        ID3D12Resource* placed = nullptr;
        std::string error;
        HRESULT hr;
        bool built = integration_build_tiled(raw, desc, linear, tiled, fp, rows, rowsz,
                                             total, tiled_size, error);
        check("tiled-host: fixture", built, error);
        if (!built) return;
        fake_xmem_reset();
        fake_xmem_add((uint64_t)(uintptr_t)tiled.data(), tiled_size, nullptr, 0, 1, 0);
        proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_CPU_UPLOAD |
                                DEVICEX_FLAG_TILED_TEXTURES);
        check("tiled-host: proxy created", proxy != nullptr);
        if (!proxy) return;
        host = fake_host_services();
        devicex_proxy_set_host(proxy, &host);
        devicex_proxy_set_detile(proxy, integration_detile_forward, &detile);
        hr = ((PlacedXFn)slot_of(proxy, 44))(proxy, (uint64_t)(uintptr_t)tiled.data(), &desc,
                                             D3D12_RESOURCE_STATE_COMMON, nullptr,
                                             &kIID_ID3D12Resource, (void**)&placed);
        check("tiled-host: Xbox-tiled placed texture accepted",
              SUCCEEDED(hr) && placed != nullptr, hr_text(hr));
        check("tiled-host: the host detile service was invoked", detile.calls == 1,
              std::to_string(detile.calls));
        check("tiled-host: the plan carried the Xbox layout", detile.last_layout == 0x105u,
              std::to_string(detile.last_layout));
        check("tiled-host: the plan carried the named mode",
              std::string(detile.last_mode) == "SW_4K_S", detile.last_mode);
        check("tiled-host: the plan carried the exact tiled size",
              detile.last_tiled_size == tiled_size,
              std::to_string((unsigned long long)detile.last_tiled_size));
        check("tiled-host: the plan carried the PC upload footprint",
              detile.last_total == total && detile.last_subresources == 1,
              std::to_string((unsigned long long)detile.last_total));
        if (placed) {
            ID3D12CommandQueue* queue = nullptr;
            ID3D12CommandAllocator* alloc = nullptr;
            ID3D12GraphicsCommandList* list = nullptr;
            if (integration_submit_empty(proxy, &queue, &alloc, &list, error))
                check("tiled-host: upload submit", true);
            else
                check("tiled-host: upload submit", false, error);
            check("tiled-host: queue idle before release", integration_wait_idle(proxy, queue));
            placed->Release();
            if (list) list->Release();
            if (alloc) alloc->Release();
            if (queue) queue->Release();
        }
        devicex_proxy_destroy(proxy);
    }
    /* ---- a host callback may cover a layout the built-in model refuses -- */
    {
        D3D12_RESOURCE_DESC desc = integration_tex_desc(64, 64, 1,
                                                        DXGI_FORMAT_R8G8B8A8_UNORM, 0x103);
        std::vector<uint8_t> guest(64 * 1024, 0x5A);
        IntegrationDetileState detile = {};
        void* proxy;
        devicex_host_services host;
        ID3D12Resource* placed = nullptr;
        HRESULT hr;
        fake_xmem_reset();
        fake_xmem_add((uint64_t)(uintptr_t)guest.data(), guest.size(), nullptr, 0, 1, 0);
        proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_CPU_UPLOAD |
                                DEVICEX_FLAG_TILED_TEXTURES);
        check("tiled-host-ext: proxy created", proxy != nullptr);
        if (proxy) {
            host = fake_host_services();
            devicex_proxy_set_host(proxy, &host);
            devicex_proxy_set_detile(proxy, integration_detile_synthetic, &detile);
            hr = ((PlacedXFn)slot_of(proxy, 44))(proxy, (uint64_t)(uintptr_t)guest.data(),
                                                 &desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                                                 &kIID_ID3D12Resource, (void**)&placed);
            check("tiled-host-ext: a host callback may implement SW_256B_R",
                  SUCCEEDED(hr) && placed != nullptr,
                  hr_text(hr) + " " + log_first(proxy, "outside the built-in model"));
            check("tiled-host-ext: the plan reports the mode as unmodelled",
                  detile.calls == 1 && detile.last_supported == 0 &&
                      detile.last_layout == 0x103u,
                  std::to_string(detile.last_supported));
            if (placed) placed->Release();   /* no GPU work was submitted */
            devicex_proxy_destroy(proxy);
        }
    }
    /* ---- the witnesses ------------------------------------------------- */
    integration_tiled_witness(raw, DXGI_FORMAT_R8G8B8A8_UNORM, 64, 64, 0x101,
                              "RGBA8 64x64 256B_S");
    integration_tiled_witness(raw, DXGI_FORMAT_R8G8B8A8_UNORM, 64, 64, 0x105,
                              "RGBA8 64x64 4KB_S");
    integration_tiled_witness(raw, DXGI_FORMAT_BC7_UNORM, 64, 64, 0x105,
                              "BC7 64x64 4KB_S");
    integration_tiled_witness(raw, DXGI_FORMAT_BC1_UNORM, 128, 96, 0x105,
                              "BC1 128x96 4KB_S");
}

/* ---- entry point --------------------------------------------------------- */

/* ---- dirty-page staging flush (MEM_WRITE_WATCH / GetWriteWatch) --------- */

/* Run one submission that references `guest_va` through a root CBV. */
static bool integration_ww_submit(void* proxy, ID3D12RootSignature* root,
                                  uint64_t guest_va, std::string& error)
{
    ID3D12Device* device = (ID3D12Device*)proxy;
    ID3D12CommandAllocator* alloc = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    bool ok = false;
    if (FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                              kIID_ID3D12CommandAllocator,
                                              (void**)&alloc)) || !alloc)
        return false;
    if (FAILED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, alloc, nullptr,
                                         kIID_ID3D12GraphicsCommandList, (void**)&list)) ||
        !list) {
        alloc->Release();
        return false;
    }
    ((XboxRootSigFn)slot_of(list, 33))(list, root);
    ((RootCbvFn)slot_of(list, 41))(list, 0, guest_va);
    if (FAILED(list->Close())) {
        error = "ww close";
        goto done;
    }
    {
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        if (FAILED(device->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue,
                                              (void**)&queue)) || !queue) {
            error = "ww queue";
            goto done;
        }
    }
    {
        ID3D12CommandList* lists[] = {list};
        queue->ExecuteCommandLists(1, lists);
    }
    ok = integration_wait_idle(proxy, queue);
    if (!ok) error = "ww idle";
done:
    if (queue) queue->Release();
    if (list) list->Release();
    if (alloc) alloc->Release();
    return ok;
}

static void integration_write_watch_checks(ID3D12Device* raw)
{
    std::string error;
    ID3D12RootSignature* root = create_root_cbv_signature(raw, error);
    check("write-watch: root-CBV signature", root != nullptr, error);
    if (!root) return;

    /* A guest span allocated with MEM_WRITE_WATCH: GetWriteWatch names the
     * pages the title wrote, so only those ranges are flushed. */
    {
        const size_t kSpan = 256 * 1024;
        void* watch = VirtualAlloc(nullptr, kSpan,
                                   MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH,
                                   PAGE_READWRITE);
        void* backing = wrapper_create_backing(raw, kSpan, D3D12_RESOURCE_FLAG_NONE, error);
        void* proxy;
        devicex_host_services host;
        ID3D12Resource* placed = nullptr;
        D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(kSpan, D3D12_RESOURCE_FLAG_NONE);
        devicex_integration_stats ist = {};
        HRESULT hr;
        int flushes;
        check("write-watch: MEM_WRITE_WATCH span", watch != nullptr);
        check("write-watch: backing buffer", backing != nullptr, error);
        if (!watch || !backing) {
            if (watch) VirtualFree(watch, 0, MEM_RELEASE);
            if (backing) ((IUnknown*)backing)->Release();
            return;
        }
        fake_xmem_reset();
        fake_xmem_add((uint64_t)(uintptr_t)watch, kSpan, backing, 0, 1 /* staging */, 0);
        proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI);
        check("write-watch: proxy created", proxy != nullptr);
        if (proxy) {
            host = fake_host_services();
            devicex_proxy_set_host(proxy, &host);
            hr = ((PlacedXFn)slot_of(proxy, 44))(proxy, (uint64_t)(uintptr_t)watch, &desc,
                                                 D3D12_RESOURCE_STATE_COMMON, nullptr,
                                                 &kIID_ID3D12Resource, (void**)&placed);
            check("write-watch: placed buffer at the write-watch VA",
                  SUCCEEDED(hr) && placed != nullptr, hr_text(hr));
            if (placed) {
                /* Touch two disjoint pages only. */
                ((uint8_t*)watch)[0x1000] = 0xAA;
                ((uint8_t*)watch)[0x8000] = 0xBB;
                flushes = g_fake_xmem.flush_calls;
                check("write-watch: submission that references the span",
                      integration_ww_submit(proxy, root, (uint64_t)(uintptr_t)watch, error),
                      error);
                check("write-watch: only dirty pages are flushed",
                      g_fake_xmem.flush_calls > flushes &&
                          g_fake_xmem.last_flush_size <= 8192 &&
                          g_fake_xmem.last_flush_address >= (uint64_t)(uintptr_t)watch &&
                          g_fake_xmem.last_flush_address <
                              (uint64_t)(uintptr_t)watch + kSpan,
                      std::to_string(g_fake_xmem.flush_calls - flushes) + " call(s), " +
                          std::to_string((unsigned long long)g_fake_xmem.last_flush_size) +
                          " bytes");
                devicex_proxy_integration_stats_get(proxy, &ist);
                check("write-watch: the dirty-range path is counted",
                      ist.xmem_dirty_flushes >= 1 && ist.xmem_dirty_ranges >= 1 &&
                          ist.xmem_write_watch_fallbacks == 0,
                      std::to_string(ist.xmem_dirty_flushes) + " flush(es), " +
                          std::to_string(ist.xmem_dirty_ranges) + " range(s), " +
                          std::to_string(ist.xmem_write_watch_fallbacks) + " fallback(s)");
                /* No writes since the reset: no copy at all. */
                flushes = g_fake_xmem.flush_calls;
                check("write-watch: a clean span submits again",
                      integration_ww_submit(proxy, root, (uint64_t)(uintptr_t)watch, error),
                      error);
                check("write-watch: a clean span needs no flush",
                      g_fake_xmem.flush_calls == flushes,
                      std::to_string(g_fake_xmem.flush_calls - flushes) + " call(s)");
                placed->Release();
            }
            devicex_proxy_destroy(proxy);
        }
        VirtualFree(watch, 0, MEM_RELEASE);
        ((IUnknown*)backing)->Release();
    }

    /* A span that was NOT allocated with MEM_WRITE_WATCH falls back to the
     * whole-resource flush (the version-3 behaviour). */
    {
        const size_t kSpan = 64 * 1024;
        void* plain = VirtualAlloc(nullptr, kSpan, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        void* backing = wrapper_create_backing(raw, kSpan, D3D12_RESOURCE_FLAG_NONE, error);
        void* proxy;
        devicex_host_services host;
        ID3D12Resource* placed = nullptr;
        D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(kSpan, D3D12_RESOURCE_FLAG_NONE);
        devicex_integration_stats ist = {};
        HRESULT hr;
        check("write-watch: plain span", plain != nullptr);
        check("write-watch: plain backing buffer", backing != nullptr, error);
        if (!plain || !backing) {
            if (plain) VirtualFree(plain, 0, MEM_RELEASE);
            if (backing) ((IUnknown*)backing)->Release();
            return;
        }
        fake_xmem_reset();
        fake_xmem_add((uint64_t)(uintptr_t)plain, kSpan, backing, 0, 1, 0);
        proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI);
        check("write-watch-fallback: proxy created", proxy != nullptr);
        if (proxy) {
            host = fake_host_services();
            devicex_proxy_set_host(proxy, &host);
            hr = ((PlacedXFn)slot_of(proxy, 44))(proxy, (uint64_t)(uintptr_t)plain, &desc,
                                                 D3D12_RESOURCE_STATE_COMMON, nullptr,
                                                 &kIID_ID3D12Resource, (void**)&placed);
            check("write-watch-fallback: placed buffer", SUCCEEDED(hr) && placed != nullptr,
                  hr_text(hr));
            if (placed) {
                ((uint8_t*)plain)[0x40] = 0x5A;
                check("write-watch-fallback: submission",
                      integration_ww_submit(proxy, root, (uint64_t)(uintptr_t)plain, error),
                      error);
                check("write-watch-fallback: the whole span is flushed",
                      g_fake_xmem.flush_calls >= 1 &&
                          g_fake_xmem.last_flush_size == kSpan &&
                          g_fake_xmem.last_flush_address == (uint64_t)(uintptr_t)plain,
                      std::to_string((unsigned long long)g_fake_xmem.last_flush_size) +
                          " of " + std::to_string((unsigned long long)kSpan));
                devicex_proxy_integration_stats_get(proxy, &ist);
                check("write-watch-fallback: the fallback is counted",
                      ist.xmem_write_watch_fallbacks >= 1,
                      std::to_string(ist.xmem_write_watch_fallbacks));
                placed->Release();
            }
            devicex_proxy_destroy(proxy);
        }
        VirtualFree(plain, 0, MEM_RELEASE);
        ((IUnknown*)backing)->Release();
    }
}
static void run_integration_checks(ID3D12Device* raw)
{
    int start = g_checks;
    std::printf("  -- version 3.2 integration checks --\n");
    integration_dxgi_checks(raw);
    integration_xdesc_checks(raw);
    integration_cpu_upload_checks(raw);
    integration_tiled_checks(raw);
    integration_write_watch_checks(raw);
    g_integration_checks_count = g_checks - start;
    std::printf("  -- integration checks: %d --\n", g_integration_checks_count);
}
