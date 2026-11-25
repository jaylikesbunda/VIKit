/* wrapper_checks.inc -- version-3 acceptance checks (included by
 * test_devicex_proxy.cpp; shares its helpers).
 *
 * Covers:
 *   - real COM wrappers for ID3D12Device/CommandQueue/GraphicsCommandList/
 *     Resource/DescriptorHeap/PipelineState, with bidirectional guest <-> PC
 *     lookup and fail-closed unknown slots;
 *   - CreatePlacedResourceX (device +0x160) over an XMem GPU range, with
 *     backing/offset tracking, descriptor offset adjustment, barrier state
 *     translation, guest->PC GPU VA translation and the automatic CPU->GPU
 *     staging flush before ExecuteCommandLists;
 *   - PSO capture on device slots 10/11/86 and +0x1F0, the translated-DXIL
 *     cache, miss dumps and the diagnostic fallback shader;
 *   - the DXBC MD5 recomputation;
 *   - PresentX / SignalX / WaitX and the device frame-event slots 78/79/80
 *     dispatched to a presentx-bridge.
 *
 * The host services (gdkhost XMem GPU registry, presentx-bridge) are replaced
 * by test doubles that implement the exact same ABI, so the dispatch logic is
 * checked without loading either library.  A separate, opt-in build
 * (-WithPresentX) links the real presentx-bridge for an end-to-end frame.
 */

#ifdef DEVICEX_TEST_PRESENTX_REAL
#include "presentx_bridge.h"
#endif

/* ---- XMem registry double ------------------------------------------------ */

#define FAKE_XMEM_RANGES 8
#define FAKE_XMEM_NOT_GPU_VISIBLE 14   /* GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE */

struct FakeXmemRange {
    uint64_t va;
    uint64_t size;
    void* backing;
    uint64_t offset;
    uint64_t resource_size;
    uint32_t backend;        /* 0 none, 1 staging, 2 CPU-visible */
    uint32_t cpu_visible;
    uint32_t used;
};

struct FakeXmem {
    FakeXmemRange ranges[FAKE_XMEM_RANGES];
    int resolve_calls;
    int flush_calls;
    int refresh_calls;
    int set_state_calls;
    uint64_t last_flush_address;
    uint64_t last_flush_size;
    uint32_t last_state;
};

static FakeXmem g_fake_xmem;

static void fake_xmem_reset()
{
    std::memset(&g_fake_xmem, 0, sizeof(g_fake_xmem));
}

static FakeXmemRange* fake_xmem_add(uint64_t va, uint64_t size, void* backing,
                                    uint64_t offset, uint32_t backend,
                                    uint32_t cpu_visible)
{
    for (int i = 0; i < FAKE_XMEM_RANGES; i++) {
        if (g_fake_xmem.ranges[i].used) continue;
        FakeXmemRange& range = g_fake_xmem.ranges[i];
        range.va = va;
        range.size = size;
        range.backing = backing;
        range.offset = offset;
        range.resource_size = size + offset;
        range.backend = backend;
        range.cpu_visible = cpu_visible;
        range.used = 1;
        return &range;
    }
    return nullptr;
}

static FakeXmemRange* fake_xmem_find(uint64_t va)
{
    for (int i = 0; i < FAKE_XMEM_RANGES; i++) {
        FakeXmemRange& range = g_fake_xmem.ranges[i];
        if (!range.used) continue;
        if (va >= range.va && va - range.va < range.size) return &range;
    }
    return nullptr;
}

static int32_t DEVICEX_CALL fake_xmem_resolve(const void* address, void** resource,
                                              uint64_t* gpu_va,
                                              uint64_t* offset_in_resource)
{
    uint64_t va = (uint64_t)(uintptr_t)address;
    FakeXmemRange* range;
    g_fake_xmem.resolve_calls++;
    if (resource) *resource = nullptr;
    if (gpu_va) *gpu_va = 0;
    if (offset_in_resource) *offset_in_resource = 0;
    range = fake_xmem_find(va);
    if (!range) return FAKE_XMEM_NOT_GPU_VISIBLE;
    if (resource) *resource = range->backing;
    if (gpu_va) *gpu_va = va;
    if (offset_in_resource) *offset_in_resource = range->offset + (va - range->va);
    return 0;
}

static int32_t DEVICEX_CALL fake_xmem_flush(void* address, size_t size)
{
    g_fake_xmem.flush_calls++;
    g_fake_xmem.last_flush_address = (uint64_t)(uintptr_t)address;
    g_fake_xmem.last_flush_size = (uint64_t)size;
    return 0;
}

static int32_t DEVICEX_CALL fake_xmem_refresh(void* address, size_t size)
{
    (void)address;
    (void)size;
    g_fake_xmem.refresh_calls++;
    return 0;
}

static int32_t DEVICEX_CALL fake_xmem_set_state(void* address, uint32_t state)
{
    (void)address;
    g_fake_xmem.set_state_calls++;
    g_fake_xmem.last_state = state;
    return 0;
}

static int32_t DEVICEX_CALL fake_xmem_backend(const void* address, uint32_t* backend,
                                              uint32_t* cpu_visible, uint64_t* size,
                                              uint64_t* resource_size)
{
    FakeXmemRange* range = fake_xmem_find((uint64_t)(uintptr_t)address);
    if (!range) return FAKE_XMEM_NOT_GPU_VISIBLE;
    if (backend) *backend = range->backend;
    if (cpu_visible) *cpu_visible = range->cpu_visible;
    if (size) *size = range->size;
    if (resource_size) *resource_size = range->resource_size;
    return 0;
}

/* ---- presentx-bridge double --------------------------------------------- */

struct FakePxbPlane {
    void* src;
    uint32_t src_state;
    uint64_t token;
    int32_t src_rect[4];
    int32_t dst_rect[4];
    uint32_t flags;
};

struct FakePxb {
    int create_calls;
    int destroy_calls;
    int present_calls;
    int wait_calls;
    int stats_calls;
    int wait_idle_calls;
    void* device;
    void* queue;
    uint32_t width;
    uint32_t height;
    uint32_t format;
    uint32_t flags;
    uint32_t plane_count;
    FakePxbPlane planes[8];
    uint32_t present_flags;
    uint32_t interval_us;
    int interval_calls;
    uint32_t schedule_offset_us;
    int schedule_calls;
    uint64_t last_token;
    uint32_t last_timeout_ms;
    uint32_t wait_flags;
    uint64_t next_token;
    long wait_result;
    long present_result;
    long create_result;
};

static FakePxb g_fake_pxb;
static int g_fake_pxb_bridge;

static void fake_pxb_reset()
{
    std::memset(&g_fake_pxb, 0, sizeof(g_fake_pxb));
    g_fake_pxb.next_token = 42;
    g_fake_pxb.wait_result = 0;
    g_fake_pxb.present_result = 0;
    g_fake_pxb.create_result = 0;
}

static long DEVICEX_CALL fake_pxb_create(void* device, void* queue,
                                         const devicex_presentx_desc* desc, void** out)
{
    g_fake_pxb.create_calls++;
    g_fake_pxb.device = device;
    g_fake_pxb.queue = queue;
    if (desc) {
        g_fake_pxb.width = desc->width;
        g_fake_pxb.height = desc->height;
        g_fake_pxb.format = desc->format;
        g_fake_pxb.flags = desc->flags;
    }
    if (g_fake_pxb.create_result < 0) {
        if (out) *out = nullptr;
        return g_fake_pxb.create_result;
    }
    if (out) *out = &g_fake_pxb_bridge;
    return 0;
}

static long DEVICEX_CALL fake_pxb_destroy(void* bridge)
{
    (void)bridge;
    g_fake_pxb.destroy_calls++;
    return 0;
}

static long DEVICEX_CALL fake_pxb_present(void* bridge, uint32_t plane_count,
                                          const devicex_presentx_plane* planes,
                                          uint32_t flags)
{
    (void)bridge;
    g_fake_pxb.present_calls++;
    g_fake_pxb.plane_count = plane_count;
    g_fake_pxb.present_flags = flags;
    g_fake_pxb.last_token = plane_count ? planes[0].token : 0u;
    for (uint32_t i = 0; i < plane_count && i < 8; i++) {
        g_fake_pxb.planes[i].src = planes[i].src;
        g_fake_pxb.planes[i].src_state = planes[i].src_state;
        g_fake_pxb.planes[i].token = planes[i].token;
        g_fake_pxb.planes[i].src_rect[0] = planes[i].src_rect.left;
        g_fake_pxb.planes[i].src_rect[1] = planes[i].src_rect.top;
        g_fake_pxb.planes[i].src_rect[2] = planes[i].src_rect.right;
        g_fake_pxb.planes[i].src_rect[3] = planes[i].src_rect.bottom;
        g_fake_pxb.planes[i].dst_rect[0] = planes[i].dst_rect.left;
        g_fake_pxb.planes[i].dst_rect[1] = planes[i].dst_rect.top;
        g_fake_pxb.planes[i].dst_rect[2] = planes[i].dst_rect.right;
        g_fake_pxb.planes[i].dst_rect[3] = planes[i].dst_rect.bottom;
        g_fake_pxb.planes[i].flags = planes[i].flags;
    }
    return g_fake_pxb.present_result;
}

static long DEVICEX_CALL fake_pxb_wait_idle(void* bridge)
{
    (void)bridge;
    g_fake_pxb.wait_idle_calls++;
    return 0;
}

static long DEVICEX_CALL fake_pxb_set_interval(void* bridge, uint32_t interval_us)
{
    (void)bridge;
    g_fake_pxb.interval_calls++;
    g_fake_pxb.interval_us = interval_us;
    return 0;
}

static long DEVICEX_CALL fake_pxb_schedule(void* bridge, uint32_t offset_us)
{
    (void)bridge;
    g_fake_pxb.schedule_calls++;
    g_fake_pxb.schedule_offset_us = offset_us;
    return 0;
}

static long DEVICEX_CALL fake_pxb_wait(void* bridge, uint32_t timeout_ms, uint64_t* token)
{
    (void)bridge;
    g_fake_pxb.wait_calls++;
    g_fake_pxb.last_timeout_ms = timeout_ms;
    if (g_fake_pxb.wait_result == 0x00040205L) {   /* PXB_S_TIMEOUT */
        if (token) *token = 0;
        return g_fake_pxb.wait_result;
    }
    if (token) *token = g_fake_pxb.next_token;
    return g_fake_pxb.wait_result;
}

static long DEVICEX_CALL fake_pxb_stats(void* bridge, void* out, size_t out_size)
{
    (void)bridge;
    g_fake_pxb.stats_calls++;
    if (out && out_size >= sizeof(devicex_pxb_frame_statistics)) {
        devicex_pxb_frame_statistics* s = (devicex_pxb_frame_statistics*)out;
        std::memset(s, 0, sizeof(*s));
        s->struct_size = sizeof(*s);
        s->interval_us = g_fake_pxb.interval_us;
        s->last_present_token = g_fake_pxb.last_token;
        s->last_present_qpc = 1111;
        s->last_frame_event_qpc = 2222;
    }
    return 0;
}

static devicex_host_services fake_host_services()
{
    devicex_host_services host;
    std::memset(&host, 0, sizeof(host));
    host.struct_size = sizeof(host);
    host.version = DEVICEX_HOST_VERSION;
    host.xmem_resolve = fake_xmem_resolve;
    host.xmem_flush = fake_xmem_flush;
    host.xmem_refresh = fake_xmem_refresh;
    host.xmem_set_state = fake_xmem_set_state;
    host.xmem_backend = fake_xmem_backend;
    host.pxb_create = fake_pxb_create;
    host.pxb_destroy = fake_pxb_destroy;
    host.pxb_present = fake_pxb_present;
    host.pxb_wait_idle = fake_pxb_wait_idle;
    host.pxb_set_interval = fake_pxb_set_interval;
    host.pxb_schedule = fake_pxb_schedule;
    host.pxb_wait = fake_pxb_wait;
    host.pxb_stats = fake_pxb_stats;
    host.source = "test-double";
    return host;
}

/* ---- helpers ------------------------------------------------------------ */

typedef HRESULT (STDMETHODCALLTYPE* PlacedXFn)(void*, UINT64, const void*, UINT64,
                                               const void*, const GUID*, void**);
typedef HRESULT (STDMETHODCALLTYPE* QueueSignalXFn)(void*, void*, UINT64, UINT32);
typedef HRESULT (STDMETHODCALLTYPE* QueueWaitXFn)(void*, void*, UINT64, UINT32);
typedef HRESULT (STDMETHODCALLTYPE* PresentXFn)(void*, UINT32, const void*, const void*);
typedef HRESULT (STDMETHODCALLTYPE* FrameIntervalFn)(void*, void*, UINT32, UINT32, UINT32);
typedef HRESULT (STDMETHODCALLTYPE* ScheduleEventFn)(void*, UINT32, UINT32, const void*,
                                                     UINT32);
typedef HRESULT (STDMETHODCALLTYPE* WaitEventFn)(void*, UINT32, UINT32, void*, UINT32,
                                                 UINT64*);
typedef HRESULT (STDMETHODCALLTYPE* CreatePsoStreamFn)(void*, const void*, const GUID*,
                                                       void**);
typedef HRESULT (STDMETHODCALLTYPE* QueueExtFn)(void*, UINT64, UINT64, UINT64);
typedef void* (STDMETHODCALLTYPE* QueueDescFn)(void*, void*);
typedef HRESULT (STDMETHODCALLTYPE* FrameStatsFn)(void*, UINT64, UINT32, UINT32*, void*);
typedef HRESULT (STDMETHODCALLTYPE* CheckFeatureFn)(void*, UINT32, void*, UINT32);
typedef void (STDMETHODCALLTYPE* RootUavFn)(void*, UINT, uint64_t);
typedef void (STDMETHODCALLTYPE* RootCbvFn)(void*, UINT, uint64_t);
typedef UINT64 (STDMETHODCALLTYPE* GpuVaFn)(void*);

/* An Xbox plane record: the public D3D12XBOX_PRESENT_PLANE_PARAMETERS shape
 * (72 bytes): Token @0, ResourceCount @8, ppResources @0x10, pSrcViewRects
 * @0x18, pDestPlacementBase @0x20, ColorSpace @0x28, ScaleFilter @0x2C,
 * ExtendedDescCount @0x30, pExtendedDescs @0x38, Flags @0x40. */
struct XboxPlane {
    uint64_t token;
    uint32_t resource_count;
    uint32_t reserved;
    void* resources;          /* +0x10: ID3D12Resource** */
    void* src_rects;          /* +0x18: D3D12_RECT*      */
    void* dest_placement;     /* +0x20: D3D12XBOX_VIEW_RECT* (4 floats) */
    uint32_t color_space;     /* +0x28 */
    uint32_t scale_filter;    /* +0x2C */
    uint32_t ext_count;       /* +0x30 */
    uint32_t pad0;            /* +0x34 */
    void* ext_descs;          /* +0x38 */
    uint32_t flags;           /* +0x40 */
    uint32_t pad1;            /* +0x44 */
};
static_assert(sizeof(XboxPlane) == 72, "D3D12XBOX_PRESENT_PLANE_PARAMETERS is 72 bytes");

static D3D12_RESOURCE_DESC wrapper_buffer_desc(UINT64 size, D3D12_RESOURCE_FLAGS flags)
{
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Width = size;
    desc.Height = 1;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = 1;
    desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    desc.Flags = flags;
    return desc;
}

static void* wrapper_create_backing(ID3D12Device* raw, UINT64 size,
                                    D3D12_RESOURCE_FLAGS flags, std::string& error)
{
    D3D12_HEAP_PROPERTIES heap = heap_props(D3D12_HEAP_TYPE_DEFAULT);
    D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(size, flags);
    void* resource = nullptr;
    HRESULT hr = raw->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc,
                                              D3D12_RESOURCE_STATE_COMMON, nullptr,
                                              kIID_ID3D12Resource, &resource);
    if (FAILED(hr)) error = "backing buffer " + hr_text(hr);
    return resource;
}

static uint32_t wrapper_dump_count(const std::string& dir, const char* suffix)
{
    std::string pattern = dir + "\\*" + suffix;
    WIN32_FIND_DATAA data;
    HANDLE find = FindFirstFileA(pattern.c_str(), &data);
    uint32_t count = 0;
    if (find == INVALID_HANDLE_VALUE) return 0;
    do {
        if (!(data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) count++;
    } while (FindNextFileA(find, &data));
    FindClose(find);
    return count;
}

static std::string log_first(void* proxy, const char* needle)
{
    uint32_t count = devicex_proxy_log_count(proxy);
    for (uint32_t i = 0; i < count; i++) {
        devicex_log_entry entry = {};
        entry.struct_size = sizeof(entry);
        if (!devicex_proxy_log_get(proxy, i, &entry)) continue;
        if (std::strstr(entry.message, needle)) return entry.message;
    }
    return std::string();
}

static void wrapper_make_dump_dir(std::string& out)
{
    char temp[MAX_PATH] = "";
    GetTempPathA(MAX_PATH, temp);
    char dir[MAX_PATH];
    std::snprintf(dir, sizeof(dir), "%sdevicex-test-%lu", temp,
                  (unsigned long)GetCurrentProcessId());
    CreateDirectoryA(dir, nullptr);
    out = dir;
}

/* A root signature with a root CBV at b0: enough to record
 * SetComputeRootConstantBufferView by guest VA without a PSO. */
static ID3D12RootSignature* create_root_cbv_signature(ID3D12Device* device,
                                                      std::string& error)
{
    D3D12_ROOT_PARAMETER parameter = {};
    parameter.ParameterType = D3D12_ROOT_PARAMETER_TYPE_CBV;
    parameter.Descriptor.ShaderRegister = 0;
    parameter.Descriptor.RegisterSpace = 0;
    parameter.ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    D3D12_ROOT_SIGNATURE_DESC desc = {};
    desc.NumParameters = 1;
    desc.pParameters = &parameter;
    desc.Flags = D3D12_ROOT_SIGNATURE_FLAG_NONE;
    ID3DBlob* signature = nullptr;
    HRESULT hr = D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1,
                                             &signature, nullptr);
    if (FAILED(hr)) {
        error = "root CBV signature " + hr_text(hr);
        return nullptr;
    }
    ID3D12RootSignature* root = nullptr;
    hr = device->CreateRootSignature(0, signature->GetBufferPointer(),
                                     signature->GetBufferSize(),
                                     kIID_ID3D12RootSignature, (void**)&root);
    signature->Release();
    if (FAILED(hr) || !root) {
        error = "root CBV CreateRootSignature " + hr_text(hr);
        return nullptr;
    }
    return root;
}

/* Run a compute pipeline on a given proxy/list using guest slot numbers, so a
 * placed-at-VA UAV is exercised through the Xbox layout. */
static bool wrapper_run_placed_dispatch(void* proxy, ID3D12RootSignature* root,
                                        ID3D12PipelineState* pso, void* placed_guest,
                                        uint64_t guest_va, ID3D12Resource* readback,
                                        UINT64 bytes, std::vector<uint8_t>& out,
                                        std::string& error)
{
    ID3D12Device* device = (ID3D12Device*)proxy;
    ID3D12DescriptorHeap* heap = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12CommandQueue* queue = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    bool ok = false;
    (void)guest_va;
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        hd.NumDescriptors = 1;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        if (FAILED(device->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap,
                                                (void**)&heap)) || !heap) {
            error = "placed: heap";
            return false;
        }
    }
    {
        UINT64 sentinel = 0;
        UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
        UINT64 gpu = ((HeapStartRaxFn)slot_of(heap, 10))(heap, &sentinel);
        D3D12_UNORDERED_ACCESS_VIEW_DESC view = {};
        view.Format = DXGI_FORMAT_R32_UINT;
        view.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
        view.Buffer.NumElements = (UINT)(bytes / 4);
        D3D12_CPU_DESCRIPTOR_HANDLE ch;
        ch.ptr = (SIZE_T)cpu;
        device->CreateUnorderedAccessView((ID3D12Resource*)placed_guest, nullptr,
                                          &view, ch);
        if (FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                  kIID_ID3D12CommandAllocator,
                                                  (void**)&allocator)) || !allocator) {
            error = "placed: allocator";
            goto done;
        }
        if (FAILED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator,
                                             nullptr, kIID_ID3D12GraphicsCommandList,
                                             (void**)&list)) || !list) {
            error = "placed: list";
            goto done;
        }
        ((XboxRootSigFn)slot_of(list, 33))(list, root);
        list->SetPipelineState(pso);
        {
            /* The UAV descriptor is bound through the descriptor table. */
            ID3D12DescriptorHeap* heaps[] = { heap };
            ((XboxSetHeapsFn)slot_of(list, 32))(list, 1, heaps);
            D3D12_GPU_DESCRIPTOR_HANDLE gh;
            gh.ptr = gpu;
            ((XboxRootTableFn)slot_of(list, 35))(list, 0, gh);
        }
        list->Dispatch(1, 1, 1);
        {
            D3D12_RESOURCE_BARRIER barrier = {};
            barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            barrier.Transition.pResource = (ID3D12Resource*)placed_guest;
            barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
            barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
            barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
            list->ResourceBarrier(1, &barrier);
        }
        list->CopyBufferRegion(readback, 0, (ID3D12Resource*)placed_guest, 0, bytes);
        if (FAILED(list->Close())) {
            error = "placed: close";
            goto done;
        }
        {
            D3D12_COMMAND_QUEUE_DESC qd = {};
            qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
            if (FAILED(device->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue,
                                                  (void**)&queue)) || !queue) {
                error = "placed: queue";
                goto done;
            }
        }
        {
            ID3D12CommandList* lists[] = { list };
            queue->ExecuteCommandLists(1, lists);
        }
        if (FAILED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, kIID_ID3D12Fence,
                                       (void**)&fence)) || !fence) {
            error = "placed: fence";
            goto done;
        }
        event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (!event) {
            error = "placed: event";
            goto done;
        }
        queue->Signal(fence, 1);
        if (fence->GetCompletedValue() < 1) {
            fence->SetEventOnCompletion(1, event);
            if (WaitForSingleObject(event, 15000) != WAIT_OBJECT_0) {
                error = "placed: fence timeout";
                goto done;
            }
        }
        {
            void* mapped = nullptr;
            D3D12_RANGE range = { 0, (SIZE_T)bytes };
            if (FAILED(readback->Map(0, &range, &mapped)) || !mapped) {
                error = "placed: map";
                goto done;
            }
            out.assign((const uint8_t*)mapped, (const uint8_t*)mapped + bytes);
            D3D12_RANGE written = { 0, 0 };
            readback->Unmap(0, &written);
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
    return ok;
}

#ifdef DEVICEX_TEST_PRESENTX_REAL
/* ---- opt-in: the real presentx-bridge (build.ps1 -WithPresentX) --------- */

/* The proxy's frame-statistics mirror must match the bridge's record exactly;
 * pxb_get_frame_statistics validates struct_size. */
static_assert(sizeof(devicex_pxb_frame_statistics) == sizeof(pxb_frame_statistics),
              "devicex_pxb_frame_statistics must mirror pxb_frame_statistics");

static void* g_real_bridge;

static long DEVICEX_CALL real_pxb_create_shim(void* device, void* queue,
                                              const devicex_presentx_desc* desc,
                                              void** out)
{
    HRESULT hr = pxb_create((ID3D12Device*)device, (ID3D12CommandQueue*)queue,
                            (const pxb_desc*)desc, (pxb**)out);
    if (SUCCEEDED(hr) && out && *out) g_real_bridge = *out;
    return hr;
}

static void run_real_presentx_check(ID3D12Device* raw)
{
    /* The frame hash needs the bridge's readback target. */
    SetEnvironmentVariableA("DEVICEX_PRESENTX_READBACK", "1");
    void* proxy = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_PRESENTX_HEADLESS |
                                  DEVICEX_FLAG_IGNORE_ENV);
    check("presentx(real): proxy created", proxy != nullptr);
    if (!proxy) return;
    devicex_host_services host = fake_host_services();
    host.pxb_create = real_pxb_create_shim;
    host.pxb_destroy = (devicex_pxb_destroy_fn)(void*)pxb_destroy;
    host.pxb_present = (devicex_pxb_present_fn)(void*)pxb_present_planes;
    host.pxb_wait_idle = (devicex_pxb_wait_idle_fn)(void*)pxb_wait_idle;
    host.pxb_set_interval = (devicex_pxb_set_interval_fn)(void*)pxb_set_frame_interval;
    host.pxb_schedule = (devicex_pxb_schedule_fn)(void*)pxb_schedule_frame_event;
    host.pxb_wait = (devicex_pxb_wait_fn)(void*)pxb_wait_frame_event;
    host.pxb_stats = (devicex_pxb_stats_fn)(void*)pxb_get_frame_statistics;
    host.pxb_desc_size = (uint32_t)sizeof(pxb_desc);
    host.source = "presentx-bridge";
    devicex_proxy_set_host(proxy, &host);
    ID3D12CommandQueue* queue = nullptr;
    {
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ((ID3D12Device*)proxy)->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue,
                                                    (void**)&queue);
    }
    ID3D12Resource* texture = nullptr;
    {
        D3D12_HEAP_PROPERTIES hp = heap_props(D3D12_HEAP_TYPE_DEFAULT);
        struct { D3D12_RESOURCE_DESC desc; uint64_t ext; } x = {};
        x.desc = tex_desc(64, 64, 0x101, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
        x.desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        ((Slot260XboxFn)slot_of(proxy, 76))(proxy, &hp, 0, &x, D3D12_RESOURCE_STATE_PRESENT,
                                            nullptr, &kIID_ID3D12Resource, (void**)&texture);
    }
    if (queue && texture) {
        XboxPlane plane;
        std::memset(&plane, 0, sizeof(plane));
        plane.token = 0xBEEF;
        plane.resource_count = 1;
        plane.resources = texture;
        HRESULT hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &plane, nullptr);
        check("presentx(real): PresentX composed a frame through the real bridge",
              SUCCEEDED(hr) && g_real_bridge != nullptr,
              hr_text(hr) + " " + log_first(proxy, "T-PRESENTX"));
        if (g_real_bridge) {
            uint8_t hash[32];
            pxb_frame_info info = {};
            HRESULT whr = pxb_wait_idle((pxb*)g_real_bridge);
            HRESULT hhr = pxb_get_last_frame_hash((pxb*)g_real_bridge, hash, &info);
            bool nonzero = false;
            for (int i = 0; i < 32; i++) if (hash[i]) nonzero = true;
            check("presentx(real): the bridge produced a frame hash",
                  SUCCEEDED(whr) && SUCCEEDED(hhr) && nonzero && info.present_index >= 1,
                  hr_text(hhr) + " present " + std::to_string(info.present_index));
        }
        {
            UINT64 token = 0;
            HRESULT hr = ((FrameIntervalFn)slot_of(proxy, 78))(proxy, nullptr, 16667, 2, 0);
            check("presentx(real): SetFrameIntervalX on the real bridge", SUCCEEDED(hr),
                  hr_text(hr));
            hr = ((ScheduleEventFn)slot_of(proxy, 79))(proxy, 0, 0, nullptr, 0);
            check("presentx(real): ScheduleFrameEventX on the real bridge", SUCCEEDED(hr),
                  hr_text(hr));
            hr = ((WaitEventFn)slot_of(proxy, 80))(proxy, 0, 1000, nullptr, 0, &token);
            check("presentx(real): WaitFrameEventX returns a non-zero token",
                  SUCCEEDED(hr) && token != 0, hr_text(hr));
        }
        {
            /* GetFrameStatisticsX over the real pxb_frame_statistics record. */
            unsigned char record[0x38];
            uint32_t count = 1;
            uint64_t sync_qpc = 0, flip_qpc = 0;
            HRESULT hr = ((FrameStatsFn)slot_of(proxy, 81))(proxy, 0xBEEFu, 0x10000u,
                                                            &count, record);
            std::memcpy(&sync_qpc, record + 0x10, 8);
            std::memcpy(&flip_qpc, record + 0x18, 8);
            check("presentx(real): GetFrameStatisticsX reads the bridge's QPCs",
                  SUCCEEDED(hr) && count == 1 && sync_qpc != 0 && sync_qpc == flip_qpc,
                  hr_text(hr) + " count " + std::to_string(count) + " sync " +
                      std::to_string((long long)sync_qpc));
        }
    } else {
        check("presentx(real): fixtures", false);
    }
    if (texture) texture->Release();
    if (queue) queue->Release();
    devicex_proxy_destroy(proxy);
    SetEnvironmentVariableA("DEVICEX_PRESENTX_READBACK", nullptr);
}
#endif

/* ---- the checks --------------------------------------------------------- */

static int g_wrapper_checks_start = 0;
static int g_wrapper_checks_count = 0;

/* PresentX / SignalX / WaitX / frame events, in their own frame: the records
 * involved are large and this keeps the test frames small. */
static void run_presentx_checks(void* xstrict, void* xprobe, void* xnohost,
                                ID3D12Device* raw)
{
    /* ---- 5. PresentX / SignalX / WaitX / frame events ------------------- */
    {
        fake_pxb_reset();
        fake_xmem_reset();
        ID3D12CommandQueue* queue = nullptr;
        {
            D3D12_COMMAND_QUEUE_DESC qd = {};
            qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
            HRESULT hr = ((ID3D12Device*)xstrict)->CreateCommandQueue(
                &qd, kIID_ID3D12CommandQueue, (void**)&queue);
            check("presentx: DIRECT queue through the proxy", SUCCEEDED(hr) && queue,
                  hr_text(hr));
        }
        /* A texture created through +0x260, in PRESENT state, layout 0x101. */
        ID3D12Resource* texture = nullptr;
        {
            D3D12_HEAP_PROPERTIES hp = heap_props(D3D12_HEAP_TYPE_DEFAULT);
            struct { D3D12_RESOURCE_DESC desc; uint64_t ext; } x = {};
            x.desc = tex_desc(64, 64, 0x101, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
            x.desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
            HRESULT hr = ((Slot260XboxFn)slot_of(xstrict, 76))(
                xstrict, &hp, 0, &x, D3D12_RESOURCE_STATE_PRESENT, nullptr,
                &kIID_ID3D12Resource, (void**)&texture);
            check("presentx: PRESENT-state texture via +0x260", SUCCEEDED(hr) && texture,
                  hr_text(hr));
        }
        if (queue && texture) {
            XboxPlane plane;
            std::memset(&plane, 0, sizeof(plane));
            plane.token = 0x1234;
            plane.resource_count = 1;
            plane.resources = texture;
            HRESULT hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &plane, nullptr);
            check("presentx: PresentX(1 plane) dispatched to the bridge", SUCCEEDED(hr) &&
                  g_fake_pxb.present_calls == 1 && g_fake_pxb.plane_count == 1,
                  hr_text(hr) + " " + log_first(xstrict, "T-PRESENTX"));
            check("presentx: the plane carries the PC resource, state and token",
                  g_fake_pxb.planes[0].src == devicex_proxy_unwrap(texture) &&
                  g_fake_pxb.planes[0].src_state == D3D12_RESOURCE_STATE_PRESENT &&
                  g_fake_pxb.planes[0].token == 0x1234);
            check("presentx: the bridge received the underlying PC queue",
                  g_fake_pxb.queue == devicex_proxy_unwrap(queue) &&
                  g_fake_pxb.device == (void*)raw);
            {
                devicex_presentx_stats px = {};
                px.struct_size = sizeof(px);
                check("presentx: counters recorded",
                      devicex_proxy_presentx_stats_get(xstrict, &px) &&
                      px.present_calls == 1 && px.planes_presented == 1);
            }
            hr = ((PresentXFn)slot_of(queue, 30))(queue, 0, nullptr, nullptr);
            check("presentx: blank present (0 planes) accepted",
                  SUCCEEDED(hr) && g_fake_pxb.present_calls == 2 &&
                  g_fake_pxb.plane_count == 0);
            {
                XboxPlane bad = plane;
                bad.resource_count = 2;
                hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &bad, nullptr);
                check("presentx: ResourceCount 2 refused", hr == E_NOTIMPL, hr_text(hr));
                /* Source rect + destination placement (D3D12XBOX_VIEW_RECT).  A
                 * full-viewport (0,0,1,1) is the common console shape and must be
                 * accepted, not refused. */
                {
                    D3D12_RECT src = {0, 0, 64, 64};
                    float placement[4] = {0.0f, 0.0f, 1.0f, 1.0f};
                    XboxPlane rected = plane;
                    rected.src_rects = &src;
                    rected.dest_placement = placement;
                    hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &rected, nullptr);
                    check("presentx: a full-viewport source/destination rect is accepted",
                          SUCCEEDED(hr), hr_text(hr) + " " +
                          log_first(xstrict, "T-PRESENTX"));
                    check("presentx: the source rect reached the bridge",
                          g_fake_pxb.planes[0].src_rect[0] == 0 &&
                          g_fake_pxb.planes[0].src_rect[1] == 0 &&
                          g_fake_pxb.planes[0].src_rect[2] == 64 &&
                          g_fake_pxb.planes[0].src_rect[3] == 64);
                    check("presentx: the normalised destination became canvas pixels",
                          g_fake_pxb.planes[0].dst_rect[0] == 0 &&
                          g_fake_pxb.planes[0].dst_rect[1] == 0 &&
                          g_fake_pxb.planes[0].dst_rect[2] == 1920 &&
                          g_fake_pxb.planes[0].dst_rect[3] == 1080);
                    {
                        XboxPlane filtered = rected;
                        filtered.scale_filter = 1;   /* D3D12XBOX_PRESENT_PLANE_SCALE_FILTER linear */
                        hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &filtered, nullptr);
                        check("presentx: a linear scale filter maps to PXB_PLANE_FILTER_LINEAR",
                              SUCCEEDED(hr) &&
                              (g_fake_pxb.planes[0].flags & 0x0010u) != 0,
                              hr_text(hr));
                    }
                    {
                        D3D12_RECT bad_src = {0, 0, 4096, 64};
                        XboxPlane bad_rect = rected;
                        bad_rect.src_rects = &bad_src;
                        hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &bad_rect, nullptr);
                        check("presentx: an out-of-resource source rect is refused",
                              hr == E_INVALIDARG, hr_text(hr));
                    }
                    {
                        float bad_place[4] = {0.5f, 0.5f, 0.2f, 1.0f};
                        XboxPlane bad_rect = rected;
                        bad_rect.dest_placement = bad_place;
                        hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &bad_rect, nullptr);
                        check("presentx: a non-normalised destination placement is refused",
                              hr == E_INVALIDARG, hr_text(hr));
                    }
                    {
                        XboxPlane bad_cs = plane;
                        bad_cs.color_space = 99;
                        hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &bad_cs, nullptr);
                        check("presentx: an unknown colour space is refused",
                              hr == E_NOTIMPL, hr_text(hr));
                    }
                    {
                        XboxPlane ext = plane;
                        ext.ext_count = 1;
                        hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &ext, nullptr);
                        check("presentx: extended plane descriptors are refused",
                              hr == E_NOTIMPL, hr_text(hr));
                    }
                }
                hr = ((PresentXFn)slot_of(queue, 30))(queue, 3, &plane, nullptr);
                check("presentx: more than 2 planes refused", hr == E_INVALIDARG,
                      hr_text(hr));
                hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, nullptr, nullptr);
                check("presentx: NULL plane array refused", hr == E_INVALIDARG, hr_text(hr));
                {
                    unsigned char params[32] = {0};
                    float threshold = 200.0f;
                    std::memcpy(params, &threshold, 4);
                    hr = ((PresentXFn)slot_of(queue, 30))(queue, 0, nullptr, params);
                    check("presentx: out-of-range ImmediateThresholdPercent refused",
                          hr == E_INVALIDARG, hr_text(hr));
                }
                {
                    /* A PROBE-tier queue of its own: the tier comes from the
                     * wrapper's proxy, not from the call site. */
                    ID3D12CommandQueue* probe_queue = nullptr;
                    D3D12_COMMAND_QUEUE_DESC qd = {};
                    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
                    ((ID3D12Device*)xprobe)->CreateCommandQueue(
                        &qd, kIID_ID3D12CommandQueue, (void**)&probe_queue);
                    if (probe_queue) {
                        D3D12_RECT src = {0, 0, 64, 64};
                        float placement[4] = {0.0f, 0.0f, 1.0f, 1.0f};
                        XboxPlane probe_plane = plane;
                        probe_plane.src_rects = &src;
                        probe_plane.dest_placement = placement;
                        hr = ((PresentXFn)slot_of(probe_queue, 30))(probe_queue, 1,
                                                                    &probe_plane, nullptr);
                        check("presentx: PROBE forwards the same rects",
                              SUCCEEDED(hr) &&
                              g_fake_pxb.planes[0].dst_rect[2] == 1920,
                              hr_text(hr));
                        probe_queue->Release();
                    } else {
                        check("presentx: PROBE queue fixture", false);
                    }
                }
            }
            /* A non-DIRECT queue cannot present (SPEC section 7.2). */
            {
                ID3D12CommandQueue* compute_queue = nullptr;
                D3D12_COMMAND_QUEUE_DESC qd = {};
                qd.Type = D3D12_COMMAND_LIST_TYPE_COMPUTE;
                ((ID3D12Device*)xstrict)->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue,
                                                             (void**)&compute_queue);
                if (compute_queue) {
                    hr = ((PresentXFn)slot_of(compute_queue, 30))(compute_queue, 0, nullptr,
                                                                  nullptr);
                    check("presentx: a COMPUTE queue refuses PresentX", hr == E_NOTIMPL,
                          hr_text(hr));
                    compute_queue->Release();
                }
            }
            /* Frame events (device +0x270/+0x278/+0x280). */
            hr = ((FrameIntervalFn)slot_of(xstrict, 78))(xstrict, nullptr, 16667, 2, 0);
            check("frame events: SetFrameIntervalX -> pxb_set_frame_interval",
                  SUCCEEDED(hr) && g_fake_pxb.interval_calls == 1 &&
                  g_fake_pxb.interval_us == 16667, hr_text(hr));
            hr = ((FrameIntervalFn)slot_of(xstrict, 78))(xstrict, nullptr, 500, 2, 0);
            check("frame events: an out-of-range interval is refused", hr == E_INVALIDARG,
                  hr_text(hr));
            hr = ((FrameIntervalFn)slot_of(xstrict, 78))(xstrict, nullptr, 16667, 0, 0);
            check("frame events: period 0 is refused", hr == E_INVALIDARG, hr_text(hr));
            hr = ((FrameIntervalFn)slot_of(xstrict, 78))(xstrict, nullptr, 16667, 2, 1);
            check("frame events: unknown flags are refused", hr == E_NOTIMPL, hr_text(hr));
            hr = ((ScheduleEventFn)slot_of(xstrict, 79))(xstrict, 0, 100, nullptr, 0);
            check("frame events: ScheduleFrameEventX(origin) -> pxb_schedule_frame_event",
                  SUCCEEDED(hr) && g_fake_pxb.schedule_calls == 1 &&
                  g_fake_pxb.schedule_offset_us == 100, hr_text(hr));
            /* Display-flip notification (event 2): a title schedules its event
             * handles and then waits on them; PresentX must signal them or the
             * title deadlocks in WaitForSingleObject. */
            {
                HANDLE flip = CreateEventW(nullptr, FALSE, FALSE, nullptr);
                struct FlipList { uint32_t count; uint32_t pad; HANDLE* objects; } list;
                list.count = 1;
                list.pad = 0;
                list.objects = &flip;
                check("frame events: flip event fixture", flip != nullptr);
                if (flip) {
                    hr = ((ScheduleEventFn)slot_of(xstrict, 79))(xstrict, 2, 0, &list, 0);
                    check("frame events: ScheduleFrameEventX(flip) accepted", SUCCEEDED(hr),
                          hr_text(hr) + " " + log_first(xstrict, "event 2"));
                    check("frame events: the flip event is not signalled before a present",
                          WaitForSingleObject(flip, 0) == WAIT_TIMEOUT);
                    hr = ((PresentXFn)slot_of(queue, 30))(queue, 0, nullptr, nullptr);
                    check("frame events: PresentX signals the scheduled flip event",
                          SUCCEEDED(hr) &&
                          WaitForSingleObject(flip, 0) == WAIT_OBJECT_0, hr_text(hr));
                    hr = ((ScheduleEventFn)slot_of(xstrict, 79))(xstrict, 2, 0, &list, 1);
                    check("frame events: flags 1 unschedules the flip event", SUCCEEDED(hr),
                          hr_text(hr));
                    hr = ((PresentXFn)slot_of(queue, 30))(queue, 0, nullptr, nullptr);
                    check("frame events: an unscheduled flip event stays unsignalled",
                          SUCCEEDED(hr) &&
                          WaitForSingleObject(flip, 0) == WAIT_TIMEOUT, hr_text(hr));
                    hr = ((ScheduleEventFn)slot_of(xstrict, 79))(xstrict, 2, 100, &list, 0);
                    check("frame events: a non-zero flip offset is refused",
                          hr == E_NOTIMPL, hr_text(hr));
                    hr = ((ScheduleEventFn)slot_of(xstrict, 79))(xstrict, 2, 0, nullptr, 0);
                    check("frame events: a NULL flip list clears the event", SUCCEEDED(hr),
                          hr_text(hr));
                    hr = ((PresentXFn)slot_of(queue, 30))(queue, 0, nullptr, nullptr);
                    check("frame events: the cleared flip event stays unsignalled",
                          SUCCEEDED(hr) &&
                          WaitForSingleObject(flip, 0) == WAIT_TIMEOUT, hr_text(hr));
                    CloseHandle(flip);
                }
            }
            {
                UINT64 token = 0;
                hr = ((WaitEventFn)slot_of(xstrict, 80))(xstrict, 0, 0xFFFFFFFFu, nullptr, 0,
                                                         &token);
                check("frame events: WaitFrameEventX -> pxb_wait_frame_event",
                      SUCCEEDED(hr) && token == 42 && g_fake_pxb.wait_calls == 1 &&
                      g_fake_pxb.last_timeout_ms == 0xFFFFFFFFu,
                      hr_text(hr) + " token " + std::to_string((unsigned long long)token));
                g_fake_pxb.wait_result = 0x00040205L;   /* PXB_S_TIMEOUT */
                token = 0x99;
                hr = ((WaitEventFn)slot_of(xstrict, 80))(xstrict, 0, 10, nullptr, 2, &token);
                check("frame events: a bridge timeout maps to S_FALSE with token 0",
                      hr == S_FALSE && token == 0, hr_text(hr));
                g_fake_pxb.wait_result = 0;
                hr = ((WaitEventFn)slot_of(xstrict, 80))(xstrict, 0, 10, nullptr, 0, nullptr);
                check("frame events: a NULL token is refused", hr == E_INVALIDARG,
                      hr_text(hr));
                hr = ((WaitEventFn)slot_of(xstrict, 80))(xstrict, 1, 10, nullptr, 0, &token);
                check("frame events: an unknown event id is refused", hr == E_NOTIMPL,
                      hr_text(hr));
            }
            /* SignalX / WaitX. */
            {
                ID3D12Fence* fence = nullptr;
                ((ID3D12Device*)xstrict)->CreateFence(0, D3D12_FENCE_FLAG_NONE,
                                                      kIID_ID3D12Fence, (void**)&fence);
                if (fence) {
                    hr = ((QueueSignalXFn)slot_of(queue, 23))(queue, fence, 7, 0);
                    check("queue: SignalX(fence, 7, 0) forwarded to PC Signal",
                          SUCCEEDED(hr) && fence->GetCompletedValue() == 7, hr_text(hr));
                    hr = ((QueueSignalXFn)slot_of(queue, 23))(queue, fence, 8, 0x08000000u);
                    check("queue: SignalX accepts the observed flag 0x08000000",
                          SUCCEEDED(hr), hr_text(hr));
                    hr = ((QueueSignalXFn)slot_of(queue, 23))(queue, fence, 9, 1);
                    check("queue: SignalX refuses an unknown flag", hr == E_INVALIDARG,
                          hr_text(hr));
                    hr = ((QueueSignalXFn)slot_of(queue, 23))(queue, nullptr, 9, 0);
                    check("queue: SignalX refuses a NULL fence", hr == E_POINTER, hr_text(hr));
                    hr = ((QueueWaitXFn)slot_of(queue, 15))(queue, fence, 8, 0);
                    check("queue: WaitX(fence, 8) forwarded to PC Wait", SUCCEEDED(hr),
                          hr_text(hr));
                    hr = ((QueueWaitXFn)slot_of(queue, 15))(queue, fence, 8, 1);
                    check("queue: WaitX refuses unmeasured flags", hr == E_NOTIMPL,
                          hr_text(hr));
                    fence->Release();
                }
            }
            /* Queue slots 19-29 against xvalkyrie's d3d12x device.cpp:
             * 19-22/24-25 are the console's PIX/SuspendX/ResumeX/
             * InsertWaitOnPresentX family (ignored there), 26 is GetDesc, and
             * 27-29 are page-mapping methods with unknown semantics. */
            {
                static const UINT k_noop[] = {19, 20, 21, 22, 24, 25, 31};
                size_t n;
                for (n = 0; n < sizeof(k_noop) / sizeof(k_noop[0]); n++) {
                    hr = ((QueueExtFn)slot_of(queue, k_noop[n]))(queue, 1, 2, 3);
                    check(("queue-ext: slot " + std::to_string(k_noop[n]) +
                              " is a safe no-op").c_str(),
                          hr == S_OK, hr_text(hr));
                }
                check("queue-ext: the no-op is logged once per slot",
                      log_first(xstrict, "T-QUEUE-EXT-NOOP").find("slot 19") !=
                          std::string::npos,
                      log_first(xstrict, "T-QUEUE-EXT-NOOP"));
                {
                    D3D12_COMMAND_QUEUE_DESC got = {};
                    void* ret = ((QueueDescFn)slot_of(queue, 26))(queue, &got);
                    check("queue-ext: slot 26 GetDesc forwards to PC slot 18",
                          got.Type == D3D12_COMMAND_LIST_TYPE_DIRECT && ret == &got,
                          std::to_string((int)got.Type));
                }
                for (UINT slot = 27; slot <= 29; slot++) {
                    hr = ((QueueExtFn)slot_of(queue, slot))(queue, 0, 0, 0);
                    check(("queue-ext: slot " + std::to_string(slot) +
                              " (page mapping) fails closed").c_str(),
                          hr == E_NOTIMPL, hr_text(hr));
                }
            }
            /* GetFrameStatisticsX (device slot 81, 0x38-byte record). */
            {
                unsigned char records[4 * 0x38];
                uint32_t count;
                UINT32 kind = 0;
                UINT64 value = 0;
                UINT32 interval = 0;
                UINT32 period = 0;
                /* Present a token so the statistics service has a frame. */
                plane.token = 0x2222;
                hr = ((PresentXFn)slot_of(queue, 30))(queue, 1, &plane, nullptr);
                check("frame stats: a token-bearing frame was presented", SUCCEEDED(hr),
                      hr_text(hr));
                count = 4;
                hr = ((FrameStatsFn)slot_of(xstrict, 81))(xstrict, 0, 0x10000u, &count,
                                                          records);
                check("frame stats: token 0 is refused", hr == E_INVALIDARG, hr_text(hr));
                count = 4;
                hr = ((FrameStatsFn)slot_of(xstrict, 81))(xstrict, 0x2222, 0x4u, &count,
                                                          records);
                check("frame stats: an unmeasured kind bit is refused",
                      hr == E_INVALIDARG, hr_text(hr));
                count = 4;
                hr = ((FrameStatsFn)slot_of(xstrict, 81))(xstrict, 0x9999, 0x10000u, &count,
                                                          records);
                check("frame stats: an unknown token is S_FALSE with no records",
                      hr == S_FALSE && count == 0, hr_text(hr));
                count = 4;
                hr = ((FrameStatsFn)slot_of(xstrict, 81))(xstrict, 0x2222, 0x10000u, &count,
                                                          records);
                std::memcpy(&kind, records + 0, 4);
                std::memcpy(&value, records + 0x10, 8);
                check("frame stats: a display record has kind 0x10000 and the flip QPC",
                      hr == S_OK && count == 1 && kind == 0x10000u && value == 1111,
                      hr_text(hr) + " count " + std::to_string(count) + " kind " +
                          std::to_string(kind));
                count = 4;
                hr = ((FrameStatsFn)slot_of(xstrict, 81))(xstrict, 0x2222,
                                                          0x1u | 0x10000u, &count, records);
                std::memcpy(&kind, records + 0, 4);
                std::memcpy(&interval, records + 8, 4);
                std::memcpy(&period, records + 12, 4);
                std::memcpy(&kind, records + 0x38, 4);
                check("frame stats: interval + display records fill two 0x38 slots",
                      hr == S_OK && count == 2 && interval == 16667u && period == 2u &&
                          kind == 0x10000u,
                      hr_text(hr) + " count " + std::to_string(count) + " interval " +
                          std::to_string(interval) + " period " + std::to_string(period));
                count = 1;
                hr = ((FrameStatsFn)slot_of(xstrict, 81))(xstrict, 0x2222, 0x100u, &count,
                                                          records);
                check("frame stats: the GPU-duration kind is partial (S_FALSE)",
                      hr == S_FALSE && count == 1, hr_text(hr));
                count = 0;
                hr = ((FrameStatsFn)slot_of(xstrict, 81))(xstrict, 0x2222, 0x10000u, &count,
                                                          records);
                check("frame stats: a zero-capacity query reports zero records",
                      hr == S_OK && count == 0, hr_text(hr));
                hr = ((FrameStatsFn)slot_of(xstrict, 81))(xstrict, 0x2222, 0x10000u, nullptr,
                                                          records);
                check("frame stats: a NULL pCount is refused", hr == E_POINTER, hr_text(hr));
            }
        } else {
            check("presentx: fixtures created", false);
        }
        /* Without host services, PresentX must refuse instead of guessing. */
        {
            ID3D12CommandQueue* nohost_queue = nullptr;
            D3D12_COMMAND_QUEUE_DESC qd = {};
            qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
            ((ID3D12Device*)xnohost)->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue,
                                                          (void**)&nohost_queue);
            if (nohost_queue) {
                HRESULT hr = ((PresentXFn)slot_of(nohost_queue, 30))(nohost_queue, 0,
                                                                     nullptr, nullptr);
                check("presentx: no presentx-bridge host service -> E_NOTIMPL",
                      hr == E_NOTIMPL, hr_text(hr));
                nohost_queue->Release();
            }
        }
        if (texture) texture->Release();
        if (queue) queue->Release();
    }

}

/* ---- inline PM4 state: the console object layout ----------------------
 *
 * A console title treats a device/queue/list/allocator/PSO object as a
 * 0x600-byte record whose tail carries inline PM4 state and writes that state
 * itself (SetPipelineState copies 32 bytes at +0x540).  Three checks:
 *
 *   1. offsetof(real) == 0x600, and the guest-visible object really stores the
 *      PC device there (devicex_proxy_unwrap agrees);
 *   2. +0x08..+0x5FF is zero-filled on a fresh wrapper, including +0x540;
 *   3. a 32-byte write at +0x540 changes nothing outside that block: the PC
 *      pointer, the proxy's own state and a forwarded slot keep working, and
 *      the bytes the title wrote stay intact (never reinterpreted).
 */
typedef ULONG (STDMETHODCALLTYPE* AddRefFn)(void*);
typedef ULONG (STDMETHODCALLTYPE* ReleaseFn)(void*);

static void run_inline_pm4_checks(void* proxy)
{
    devicex_wrap_layout layout;
    ID3D12CommandAllocator* child = nullptr;
    HRESULT hr;

    std::memset(&layout, 0, sizeof(layout));
    layout.struct_size = sizeof(layout);
    check("inline-pm4: the wrapper layout is published",
          devicex_proxy_wrap_layout(&layout) == 1 &&
              layout.struct_size == sizeof(layout));
    check("inline-pm4: the vtable pointer is at +0x00 and the console record "
          "starts at +0x08",
          layout.vtable_offset == 0x00u && layout.console_pad_offset == 0x08u,
          std::to_string(layout.vtable_offset) + "/" +
              std::to_string(layout.console_pad_offset));

    /* The 0x600-byte record is the *child* wrapper layout: the device proxy is
     * a different struct and keeps its PC pointer at +0x08.  Create a command
     * allocator through the proxy to get a real child wrapper. */
    hr = ((ID3D12Device*)proxy)->CreateCommandAllocator(
        D3D12_COMMAND_LIST_TYPE_DIRECT, kIID_ID3D12CommandAllocator,
        (void**)&child);
    check("inline-pm4: a child wrapper was created through the proxy",
          SUCCEEDED(hr) && child != nullptr, hr_text(hr));
    if (!child) return;
    check("inline-pm4: the child is a COM wrapper, not the raw object",
          devicex_proxy_is_wrapper(child, nullptr) &&
              devicex_proxy_unwrap(child) != (void*)child);
    {
        uint8_t* base = (uint8_t*)child;
        void* at_600 = *(void**)(base + layout.real_offset);
        {
            char hex[16];
            std::snprintf(hex, sizeof(hex), "0x%X", layout.real_offset);
            check("inline-pm4: offsetof(real) == 0x600",
                  layout.real_offset == 0x600u, hex);
        }
        check("inline-pm4: +0x600 holds the real PC object (unwrap agrees)",
              at_600 != nullptr && at_600 == devicex_proxy_unwrap(child));
    }
    /* 2. +0x08..+0x5FF is zero-filled, including the 32-byte +0x540 block. */
    {
        const uint8_t* base = (const uint8_t*)child;
        uint32_t i, first = 0;
        bool zero = true;
        for (i = 0; i < layout.console_pad_size; i++) {
            if (base[layout.console_pad_offset + i] != 0) {
                zero = false;
                first = layout.console_pad_offset + i;
                break;
            }
        }
        check("inline-pm4: console record +0x08..+0x5FF is zero-filled",
              zero && layout.console_pad_offset + layout.console_pad_size == 0x600u,
              zero ? "0x5F8 bytes"
                   : ("first nonzero at +0x" + std::to_string(first)));
        check("inline-pm4: the 32-byte +0x540 block lies inside the console record",
              layout.inline_state_offset == 0x540u &&
                  layout.inline_state_size == 32u &&
                  layout.inline_state_offset + layout.inline_state_size <=
                      layout.console_pad_offset + layout.console_pad_size);
    }
    /* 3. A 32-byte write at +0x540 is inert: nothing else moves, the wrapper
     *    still works, and the bytes the title wrote are still there. */
    {
        uint8_t* base = (uint8_t*)child;
        std::vector<uint8_t> before(base + layout.console_pad_offset,
                                    base + layout.console_pad_offset +
                                        layout.console_pad_size);
        uint8_t pattern[32];
        uint32_t i, off;
        bool only_block = true;
        void* real_before = *(void**)(base + layout.real_offset);
        devicex_stats stats_before, stats_after;
        std::memset(&stats_before, 0, sizeof(stats_before));
        stats_before.struct_size = sizeof(stats_before);
        bool have_before = devicex_proxy_get_stats(proxy, &stats_before) != 0;
        AddRefFn add_ref = (AddRefFn)slot_of(child, 1);
        ReleaseFn release = (ReleaseFn)slot_of(child, 2);
        ULONG refs_before = add_ref ? add_ref(child) : 0;

        for (i = 0; i < sizeof(pattern); i++)
            pattern[i] = (uint8_t)(0xA5u ^ (i * 7u));
        std::memcpy(base + layout.inline_state_offset, pattern, sizeof(pattern));

        ULONG refs_after = release ? release(child) : 0;
        std::memset(&stats_after, 0, sizeof(stats_after));
        stats_after.struct_size = sizeof(stats_after);
        bool have_after = devicex_proxy_get_stats(proxy, &stats_after) != 0;
        for (i = 0; i < layout.console_pad_size; i++) {
            off = layout.console_pad_offset + i;
            if (off >= layout.inline_state_offset &&
                off < layout.inline_state_offset + layout.inline_state_size) {
                if (base[off] != pattern[off - layout.inline_state_offset])
                    only_block = false;
            } else if (base[off] != before[i]) {
                only_block = false;
            }
        }
        check("inline-pm4: a 32-byte write at +0x540 changes nothing else",
              only_block,
              "the rest of +0x08..+0x5FF must keep its bytes");
        check("inline-pm4: the title's +0x540 bytes stay intact and inert",
              std::memcmp(base + layout.inline_state_offset, pattern,
                          sizeof(pattern)) == 0 &&
                  *(void**)(base + layout.real_offset) == real_before &&
                  refs_before > 0 && refs_after == refs_before - 1 &&
                  have_before && have_after &&
                  stats_after.refusals == stats_before.refusals,
              "refs " + std::to_string(refs_before) + " -> " +
                  std::to_string(refs_after));
    }
    child->Release();
}

/* Called from run_all after run_wrapper_checks, so the two large frames never
 * nest (the D3D12 records here are big). */
static void run_real_presentx_entry(ID3D12Device* raw){
#ifdef DEVICEX_TEST_PRESENTX_REAL
    run_real_presentx_check(raw);
#else
    (void)raw;
#endif
}

static void run_boot_scale_checks_entry(void* xstrict, ID3D12Device* raw);

static void run_wrapper_checks(ID3D12Device* raw, const std::vector<uint8_t>& direct)
{
    (void)direct;
    g_wrapper_checks_start = g_checks;
    std::printf("  -- COM wrapper / XMem placement / PSO / PresentX checks --\n");
    std::string error;
    fake_xmem_reset();
    fake_pxb_reset();
    devicex_host_services host = fake_host_services();

    void* xstrict = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI);
    void* xprobe = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI | DEVICEX_FLAG_PROBE);
    void* xnohost = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI);
    check("wrapper: proxies created", xstrict && xprobe && xnohost);
    if (!xstrict || !xprobe || !xnohost) return;
    devicex_proxy_set_host(xstrict, &host);
    devicex_proxy_set_host(xprobe, &host);
    devicex_host_services read_back;
    std::memset(&read_back, 0, sizeof(read_back));
    read_back.struct_size = sizeof(read_back);
    check("wrapper: host services installed and readable",
          devicex_proxy_get_host(xstrict, &read_back) && read_back.xmem_resolve != nullptr &&
          read_back.pxb_create != nullptr);
    check("wrapper: a proxy without host services stays unbound",
          devicex_proxy_get_host(xnohost, &read_back) && read_back.xmem_resolve == nullptr);
    /* ---- inline PM4 state: the 0x600-byte console object layout ---------- */
    run_inline_pm4_checks(xstrict);
    /* ---- 0. opt-in safe feature floor (device slot 13) ------------------ */
    {
        void* safe = make_proxy(raw, DEVICEX_FLAG_SAFE_FEATURES);
        void* plain = make_proxy(raw, 0);
        D3D12_FEATURE_DATA_D3D12_OPTIONS5 raw5 = {}, safe5 = {}, plain5 = {};
        D3D12_FEATURE_DATA_D3D12_OPTIONS6 raw6 = {}, safe6 = {}, plain6 = {};
        D3D12_FEATURE_DATA_D3D12_OPTIONS7 raw7 = {}, safe7 = {}, plain7 = {};
        CheckFeatureFn raw_check = (CheckFeatureFn)slot_of(raw, 13);
        check("safe-features: proxies created", safe && plain);
        if (safe && plain) {
            CheckFeatureFn safe_check = (CheckFeatureFn)slot_of(safe, 13);
            CheckFeatureFn plain_check = (CheckFeatureFn)slot_of(plain, 13);
            HRESULT r5 = raw_check(raw, 27u, &raw5, sizeof(raw5));
            HRESULT r6 = raw_check(raw, 30u, &raw6, sizeof(raw6));
            HRESULT r7 = raw_check(raw, 32u, &raw7, sizeof(raw7));
            check("safe-features: the raw device answers OPTIONS5/6/7",
                  SUCCEEDED(r5) && SUCCEEDED(r6) && SUCCEEDED(r7),
                  hr_text(r5) + " " + hr_text(r6) + " " + hr_text(r7));
            check("safe-features: CheckFeatureSupport forwards without the flag",
                  SUCCEEDED(plain_check(plain, 27u, &plain5, sizeof(plain5))) &&
                      SUCCEEDED(plain_check(plain, 30u, &plain6, sizeof(plain6))) &&
                      SUCCEEDED(plain_check(plain, 32u, &plain7, sizeof(plain7))) &&
                      plain5.RaytracingTier == raw5.RaytracingTier &&
                      plain6.VariableShadingRateTier == raw6.VariableShadingRateTier &&
                      plain7.MeshShaderTier == raw7.MeshShaderTier,
                  std::to_string((int)plain5.RaytracingTier) + "/" +
                      std::to_string((int)plain6.VariableShadingRateTier) + "/" +
                      std::to_string((int)plain7.MeshShaderTier));
            check("safe-features: OPTIONS5 reports RAYTRACING_TIER_NOT_SUPPORTED",
                  SUCCEEDED(safe_check(safe, 27u, &safe5, sizeof(safe5))) &&
                      safe5.RaytracingTier == D3D12_RAYTRACING_TIER_NOT_SUPPORTED &&
                      safe5.RenderPassesTier == raw5.RenderPassesTier,
                  std::to_string((int)safe5.RaytracingTier));
            check("safe-features: OPTIONS6 reports VARIABLE_SHADING_RATE_TIER_NOT_SUPPORTED",
                  SUCCEEDED(safe_check(safe, 30u, &safe6, sizeof(safe6))) &&
                      safe6.VariableShadingRateTier ==
                          D3D12_VARIABLE_SHADING_RATE_TIER_NOT_SUPPORTED,
                  std::to_string((int)safe6.VariableShadingRateTier));
            check("safe-features: OPTIONS7 reports MESH_SHADER_TIER_NOT_SUPPORTED",
                  SUCCEEDED(safe_check(safe, 32u, &safe7, sizeof(safe7))) &&
                      safe7.MeshShaderTier == D3D12_MESH_SHADER_TIER_NOT_SUPPORTED &&
                      safe7.SamplerFeedbackTier == raw7.SamplerFeedbackTier,
                  std::to_string((int)safe7.MeshShaderTier));
            {
                devicex_integration_stats ist = {};
                devicex_proxy_integration_stats_get(safe, &ist);
                check("safe-features: patched queries are counted",
                      ist.safe_feature_queries > 0,
                      std::to_string(ist.safe_feature_queries));
            }
            check("safe-features: the patch is logged",
                  log_first(safe, "T-SAFE-FEATURES").find("T-SAFE-FEATURES") !=
                      std::string::npos,
                  log_first(safe, "T-SAFE-FEATURES"));
        }
        if (safe) devicex_proxy_destroy(safe);
        if (plain) devicex_proxy_destroy(plain);
    }
    /* DEVICEX_SAFE_FEATURES=1 (no IGNORE_ENV) enables the same floor. */
    {
        void* envproxy = nullptr;
        devicex_config cfg = {};
        cfg.struct_size = sizeof(cfg);
        cfg.version = DEVICEX_CONFIG_VERSION;
        cfg.log_limit = 64;
        _putenv_s("DEVICEX_SAFE_FEATURES", "1");
        HRESULT chr = devicex_proxy_create(raw, &cfg, &envproxy);
        _putenv_s("DEVICEX_SAFE_FEATURES", "");
        check("safe-features: DEVICEX_SAFE_FEATURES=1 creates the proxy",
              SUCCEEDED(chr) && envproxy, hr_text(chr));
        if (envproxy) {
            D3D12_FEATURE_DATA_D3D12_OPTIONS7 o7 = {};
            check("safe-features: the environment flag enables the floor",
                  SUCCEEDED(((CheckFeatureFn)slot_of(envproxy, 13))(envproxy, 32u, &o7,
                                                                   sizeof(o7))) &&
                      o7.MeshShaderTier == D3D12_MESH_SHADER_TIER_NOT_SUPPORTED,
                  std::to_string((int)o7.MeshShaderTier));
            devicex_proxy_destroy(envproxy);
        }
    }

    ID3D12RootSignature* root = create_root_signature(raw, error);
    check("wrapper: root signature", root != nullptr, error);
    ID3D12RootSignature* root_cbv = create_root_cbv_signature(raw, error);
    check("wrapper: root-CBV signature (for the VA translation check)",
          root_cbv != nullptr, error);
    if (!root || !root_cbv) return;

    /* ---- 1. real COM wrappers ------------------------------------------ */
    {
        uint32_t kind = 0;
        check("wrapper: device proxy is a wrapper", devicex_proxy_is_wrapper(xstrict, &kind) &&
              kind == 0 /* KIND_DEVICE */, std::to_string(kind));
        check("wrapper: device proxy unwraps to the real device",
              devicex_proxy_unwrap(xstrict) == (void*)raw);
        check("wrapper: pc -> guest lookup finds the device proxy",
              devicex_proxy_lookup_guest(xstrict, raw) == xstrict);
    }
    {
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        hd.NumDescriptors = 2;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        ID3D12DescriptorHeap* heap = nullptr;
        ID3D12DescriptorHeap* raw_heap = nullptr;
        HRESULT hr = ((ID3D12Device*)xstrict)->CreateDescriptorHeap(
            &hd, kIID_ID3D12DescriptorHeap, (void**)&heap);
        raw->CreateDescriptorHeap(&hd, kIID_ID3D12DescriptorHeap, (void**)&raw_heap);
        check("wrapper: descriptor heap created", SUCCEEDED(hr) && heap && raw_heap,
              hr_text(hr));
        if (heap && raw_heap) {
            void* real = devicex_proxy_unwrap(heap);
            uint32_t kind = 0xFFFFFFFFu;
            int is_wrapper = devicex_proxy_is_wrapper(heap, &kind);
            check("wrapper: heap is a wrapper (kind 1)",
                  is_wrapper == 1 && kind == 1, std::to_string(kind));
            check("wrapper: heap unwraps to a real heap", real != heap && real != nullptr);
            check("wrapper: pc -> guest lookup finds the heap wrapper",
                  devicex_proxy_lookup_guest(xstrict, real) == heap);
            check("wrapper: the real heap keeps its own PC vtable",
                  *(void**)real == *(void**)raw_heap);
            {
                ID3D12Pageable* pageable = nullptr;
                HRESULT qhr = heap->QueryInterface(
                    DEVICEX_GUID(63ee58fb,1268,4835,86,da,f0,08,ce,62,f0,d6),
                    (void**)&pageable);
                check("wrapper: QI returns the same wrapper for a supported IID",
                      qhr == S_OK && pageable == (ID3D12Pageable*)heap, hr_text(qhr));
                if (pageable) pageable->Release();
            }
            {
                devicex_stats before = {}, after = {};
                before.struct_size = after.struct_size = sizeof(devicex_stats);
                devicex_proxy_get_stats(xstrict, &before);
                HRESULT u = ((AnySlotFn)slot_of(heap, 11))(heap, nullptr, nullptr, nullptr);
                devicex_proxy_get_stats(xstrict, &after);
                check("wrapper: heap slot 11 (beyond the PC interface) refused",
                      u == E_NOTIMPL, hr_text(u));
                check("wrapper: unknown-slot refusal counted",
                      after.unknown_slot_refusals == before.unknown_slot_refusals + 1);
            }
            {
                uint32_t live_before = 0;
                devicex_stats st = {};
                st.struct_size = sizeof(devicex_stats);
                devicex_proxy_get_stats(xstrict, &st);
                live_before = st.wrapper_live;
                heap->Release();
                heap = nullptr;
                devicex_proxy_get_stats(xstrict, &st);
                check("wrapper: Release frees the wrapper", st.wrapper_live + 1 == live_before,
                      std::to_string(st.wrapper_live) + " vs " + std::to_string(live_before));
            }
        }
        if (heap) heap->Release();
        if (raw_heap) raw_heap->Release();
    }
    {
        /* Every child kind is a wrapper with a working unwrap round-trip. */
        ID3D12CommandQueue* queue = nullptr;
        ID3D12CommandAllocator* allocator = nullptr;
        ID3D12GraphicsCommandList* list = nullptr;
        ID3D12Fence* fence = nullptr;
        ID3D12Resource* resource = nullptr;
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ((ID3D12Device*)xstrict)->CreateCommandQueue(&qd, kIID_ID3D12CommandQueue,
                                                     (void**)&queue);
        ((ID3D12Device*)xstrict)->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                         kIID_ID3D12CommandAllocator,
                                                         (void**)&allocator);
        if (allocator) {
            ((ID3D12Device*)xstrict)->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                        allocator, nullptr,
                                                        kIID_ID3D12GraphicsCommandList,
                                                        (void**)&list);
        }
        ((ID3D12Device*)xstrict)->CreateFence(0, D3D12_FENCE_FLAG_NONE, kIID_ID3D12Fence,
                                              (void**)&fence);
        {
            D3D12_HEAP_PROPERTIES heap = heap_props(D3D12_HEAP_TYPE_DEFAULT);
            D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(4096,
                                                           D3D12_RESOURCE_FLAG_NONE);
            ((ID3D12Device*)xstrict)->CreateCommittedResource(
                &heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                kIID_ID3D12Resource, (void**)&resource);
        }
        bool all = queue && allocator && list && fence && resource;
        check("wrapper: queue/allocator/list/fence/resource created", all);
        if (all) {
            check("wrapper: each child is a wrapper with a distinct real object",
                  devicex_proxy_unwrap(queue) != queue &&
                  devicex_proxy_unwrap(allocator) != allocator &&
                  devicex_proxy_unwrap(list) != list &&
                  devicex_proxy_unwrap(fence) != fence &&
                  devicex_proxy_unwrap(resource) != resource);
            check("wrapper: every real object maps back to its wrapper",
                  devicex_proxy_lookup_guest(xstrict, devicex_proxy_unwrap(queue)) == queue &&
                  devicex_proxy_lookup_guest(xstrict, devicex_proxy_unwrap(list)) == list &&
                  devicex_proxy_lookup_guest(xstrict, devicex_proxy_unwrap(resource)) ==
                      resource);
            check("wrapper: GetGPUVirtualAddress on a committed wrapper is the PC VA",
                  ((GpuVaFn)slot_of(resource, 11))(resource) ==
                      ((GpuVaFn)slot_of(devicex_proxy_unwrap(resource), 11))(
                          devicex_proxy_unwrap(resource)));
        }
        if (list) {
            HRESULT u = ((AnySlotFn)slot_of(list, 87))(list, nullptr, nullptr, nullptr);
            check("wrapper: command-list slot 87 (untranslated extension) refused", u == E_NOTIMPL,
                  hr_text(u));
            list->Close();
        }
        if (resource) resource->Release();
        if (fence) fence->Release();
        if (list) list->Release();
        if (allocator) allocator->Release();
        if (queue) queue->Release();
    }

    /* ---- 2. CreatePlacedResourceX over an XMem range -------------------- */
    {
        const UINT64 backing_size = 64 * 1024;
        const uint64_t guest_va = 0x0000000200000000ull;
        void* backing = wrapper_create_backing(raw, backing_size,
                                               D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                                               error);
        check("placed: XMem backing buffer", backing != nullptr, error);
        if (backing) {
            uint64_t backing_va = ((GpuVaFn)slot_of(backing, 11))(backing);
            fake_xmem_add(guest_va, backing_size, backing, 0, 1 /* staging */, 0);
            {
                D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(4096,
                                                               D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                ID3D12Resource* placed = nullptr;
                HRESULT hr = ((PlacedXFn)slot_of(xstrict, 44))(
                    xstrict, guest_va, &desc, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    nullptr, &kIID_ID3D12Resource, (void**)&placed);
                check("placed: CreatePlacedResourceX (+0x160) accepted", SUCCEEDED(hr) &&
                      placed != nullptr, hr_text(hr));
                if (placed) {
                    check("placed: wrapper is not the backing object",
                          devicex_proxy_unwrap(placed) == backing);
                    check("placed: GetGPUVirtualAddress returns the guest VA",
                          ((GpuVaFn)slot_of(placed, 11))(placed) == guest_va);
                    devicex_resource_record rec = {};
                    rec.struct_size = sizeof(rec);
                    bool have = false;
                    for (uint32_t i = 0; i < devicex_proxy_resource_count(xstrict); i++) {
                        devicex_resource_record candidate = {};
                        candidate.struct_size = sizeof(candidate);
                        if (!devicex_proxy_resource_get(xstrict, i, &candidate)) continue;
                        if (candidate.guest == placed) { rec = candidate; have = true; }
                    }
                    check("placed: resource record carries the XMem range",
                          have && rec.kind == DEVICEX_RESOURCE_KIND_VIEW &&
                          rec.xmem_gpu_va == guest_va && rec.xmem_offset == 0 &&
                          rec.xmem_size == 4096 && rec.xmem_backing == backing &&
                          rec.pc_gpu_va == backing_va && rec.xmem_backend == 1);
                    check("placed: PC state starts at COMMON with the guest initial state kept",
                          rec.state_known == 1 && rec.pc_state == D3D12_RESOURCE_STATE_COMMON &&
                          rec.initial_state == D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    placed->Release();
                }
            }
            {
                /* A placed resource at +0x1000: the buffer view offset must be
                 * shifted by the allocation offset (4096 bytes = 1024 dwords). */
                D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(4096,
                                                               D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                ID3D12Resource* placed = nullptr;
                HRESULT hr = ((PlacedXFn)slot_of(xstrict, 44))(
                    xstrict, guest_va + 0x1000, &desc, D3D12_RESOURCE_STATE_COMMON,
                    nullptr, &kIID_ID3D12Resource, (void**)&placed);
                check("placed: second resource at +0x1000 accepted", SUCCEEDED(hr) && placed,
                      hr_text(hr));
                if (placed) {
                    devicex_stats before = {}, after = {};
                    before.struct_size = after.struct_size = sizeof(devicex_stats);
                    devicex_proxy_get_stats(xstrict, &before);
                    {
                        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
                        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
                        hd.NumDescriptors = 1;
                        ID3D12DescriptorHeap* heap = nullptr;
                        ((ID3D12Device*)xstrict)->CreateDescriptorHeap(
                            &hd, kIID_ID3D12DescriptorHeap, (void**)&heap);
                        if (heap) {
                            UINT64 sentinel = 0;
                            UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
                            D3D12_UNORDERED_ACCESS_VIEW_DESC view = {};
                            view.Format = DXGI_FORMAT_R32_UINT;
                            view.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
                            view.Buffer.NumElements = 64;
                            D3D12_CPU_DESCRIPTOR_HANDLE ch;
                            ch.ptr = (SIZE_T)cpu;
                            ((ID3D12Device*)xstrict)->CreateUnorderedAccessView(
                                placed, nullptr, &view, ch);
                            heap->Release();
                        }
                    }
                    devicex_proxy_get_stats(xstrict, &after);
                    check("placed: buffer view offset adjusted for the allocation",
                          after.descriptors_adjusted > before.descriptors_adjusted,
                          std::to_string(after.descriptors_adjusted));
                    placed->Release();
                }
            }
            {
                D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(4096, D3D12_RESOURCE_FLAG_NONE);
                void* out = (void*)0x1;
                HRESULT hr = ((PlacedXFn)slot_of(xstrict, 44))(
                    xstrict, guest_va + 2, &desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                    &kIID_ID3D12Resource, &out);
                /* The placement itself is allowed (a guest VA may have any
                 * alignment); the *descriptor* on it must refuse, because the
                 * 2-byte offset is not a whole element. */
                check("placed: placement at an unaligned offset accepted", SUCCEEDED(hr),
                      hr_text(hr));
                if (SUCCEEDED(hr) && out) {
                    D3D12_DESCRIPTOR_HEAP_DESC hd = {};
                    hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
                    hd.NumDescriptors = 1;
                    ID3D12DescriptorHeap* heap = nullptr;
                    ((ID3D12Device*)xstrict)->CreateDescriptorHeap(
                        &hd, kIID_ID3D12DescriptorHeap, (void**)&heap);
                    if (heap) {
                        UINT64 sentinel = 0;
                        UINT64 cpu = ((HeapStartRaxFn)slot_of(heap, 9))(heap, &sentinel);
                        D3D12_UNORDERED_ACCESS_VIEW_DESC view = {};
                        view.Format = DXGI_FORMAT_R32_UINT;
                        view.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
                        view.Buffer.NumElements = 64;
                        D3D12_CPU_DESCRIPTOR_HANDLE ch;
                        ch.ptr = (SIZE_T)cpu;
                        devicex_proxy_clear_log(xstrict);
                        ((ID3D12Device*)xstrict)->CreateUnorderedAccessView(
                            (ID3D12Resource*)out, nullptr, &view, ch);
                        check("placed: descriptor on an unaligned allocation offset refused",
                              log_has(xstrict, "CreateUnorderedAccessView refused"),
                              log_first(xstrict, "CreateUnorderedAccessView refused"));
                        heap->Release();
                    }
                    ((IUnknown*)out)->Release();
                }
                hr = ((PlacedXFn)slot_of(xstrict, 44))(
                    xstrict, 0xDEAD0000ull, &desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                    &kIID_ID3D12Resource, &out);
                check("placed: VA outside every XMem range refused E_INVALIDARG",
                      hr == E_INVALIDARG && out == nullptr, hr_text(hr));
                hr = ((PlacedXFn)slot_of(xstrict, 44))(
                    xstrict, 0, &desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                    &kIID_ID3D12Resource, &out);
                check("placed: VA 0 refused E_INVALIDARG", hr == E_INVALIDARG, hr_text(hr));
                {
                    D3D12_RESOURCE_DESC texture = tex_desc(64, 64, 0x101, 0);
                    hr = ((PlacedXFn)slot_of(xstrict, 44))(
                        xstrict, guest_va, &texture, D3D12_RESOURCE_STATE_COMMON, nullptr,
                        &kIID_ID3D12Resource, &out);
                    check("placed: a texture at a raw VA refused (needs tiling)",
                          hr == E_NOTIMPL && out == nullptr, hr_text(hr));
                }
                hr = ((PlacedXFn)slot_of(xnohost, 44))(
                    xnohost, guest_va, &desc, D3D12_RESOURCE_STATE_COMMON, nullptr,
                    &kIID_ID3D12Resource, &out);
                check("placed: no xmem_resolve host service -> E_NOTIMPL", hr == E_NOTIMPL,
                      hr_text(hr) + " " + log_first(xnohost, "xmem_resolve"));
            }
            /* End-to-end: dispatch into the placed-at-VA buffer through the
             * guest VA, then read it back. */
            {
                D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(256,
                                                               D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                ID3D12Resource* placed = nullptr;
                ID3D12Resource* readback = nullptr;
                HRESULT hr = ((PlacedXFn)slot_of(xstrict, 44))(
                    xstrict, guest_va, &desc, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    nullptr, &kIID_ID3D12Resource, (void**)&placed);
                readback = create_buffer((ID3D12Device*)xstrict, D3D12_HEAP_TYPE_READBACK,
                                         D3D12_RESOURCE_STATE_COPY_DEST,
                                         D3D12_RESOURCE_FLAG_NONE, 256, error);
                check("placed: dispatch fixtures created", SUCCEEDED(hr) && placed && readback,
                      hr_text(hr));
                if (placed && readback) {
                    D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
                    pd.pRootSignature = root;
                    pd.CS.pShaderBytecode = kComputeDxil;
                    pd.CS.BytecodeLength = kComputeDxilSize;
                    ID3D12PipelineState* pso = nullptr;
                    HRESULT phr = ((Slot1F0Fn)slot_of(xstrict, 62))(
                        xstrict, &pd, nullptr, nullptr, &kIID_ID3D12PipelineState,
                        (void**)&pso);
                    std::vector<uint8_t> out;
                    devicex_stats before = {}, after = {};
                    before.struct_size = after.struct_size = sizeof(devicex_stats);
                    devicex_proxy_get_stats(xstrict, &before);
                    bool ok = SUCCEEDED(phr) && pso &&
                              wrapper_run_placed_dispatch(xstrict, root, pso, placed,
                                                          guest_va, readback, 256, out,
                                                          error);
                    devicex_proxy_get_stats(xstrict, &after);
                    check("placed: dispatch through the guest VA ran", ok, error + " " +
                          hr_text(phr));
                    {
                        std::string detail = "size " + std::to_string(out.size());
                        if (out.size() >= 8) {
                            char text[96];
                            std::snprintf(text, sizeof(text), " first %u %u %u %u",
                                          ((const uint32_t*)out.data())[0],
                                          ((const uint32_t*)out.data())[1],
                                          ((const uint32_t*)out.data())[2],
                                          ((const uint32_t*)out.data())[3]);
                            detail += text;
                        }
                        check("placed: readback is i*3+7", ok && out.size() == 256 &&
                              ((const uint32_t*)out.data())[0] == 7 &&
                              ((const uint32_t*)out.data())[63] == 196, detail);
                    }
                    check("placed: barrier state rewritten from COMMON",
                          after.barriers_translated > before.barriers_translated,
                          std::to_string(after.barriers_translated));
                    check("placed: staging flush before ExecuteCommandLists",
                          after.xmem_flushes > before.xmem_flushes &&
                          g_fake_xmem.flush_calls > 0 &&
                          g_fake_xmem.last_flush_address == guest_va,
                          std::to_string(after.xmem_flushes) + " flush(es)");
                    if (pso) pso->Release();
                }
                /* A placed resource at +0x1000: the descriptor's FirstElement
                 * is shifted by the allocation offset, and CopyBufferRegion's
                 * source offset too, so the readback lands at backing+4096. */
                if (readback) {
                    D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(
                        256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                    ID3D12Resource* placed2 = nullptr;
                    HRESULT hr2 = ((PlacedXFn)slot_of(xstrict, 44))(
                        xstrict, guest_va + 0x1000, &desc,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS, nullptr,
                        &kIID_ID3D12Resource, (void**)&placed2);
                    if (SUCCEEDED(hr2) && placed2) {
                        D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
                        pd.pRootSignature = root;
                        pd.CS.pShaderBytecode = kComputeDxil;
                        pd.CS.BytecodeLength = kComputeDxilSize;
                        ID3D12PipelineState* pso = nullptr;
                        ((Slot1F0Fn)slot_of(xstrict, 62))(xstrict, &pd, nullptr, nullptr,
                                                          &kIID_ID3D12PipelineState,
                                                          (void**)&pso);
                        std::vector<uint8_t> out2;
                        bool ok2 = pso && wrapper_run_placed_dispatch(
                                              xstrict, root, pso, placed2, 0, readback, 256,
                                              out2, error);
                        check("placed: descriptor offset applied end to end (+0x1000 view)",
                              ok2 && out2.size() == 256 &&
                              ((const uint32_t*)out2.data())[0] == 7 &&
                              ((const uint32_t*)out2.data())[63] == 196,
                              error);
                        if (pso) pso->Release();
                    } else {
                        check("placed: +0x1000 view fixture", false, hr_text(hr2));
                    }
                    if (placed2) placed2->Release();
                }
                /* Root UAV by guest VA: the translation marks the placed
                 * resource pending, so the next execute flushes it. */
                if (placed) {
                    int flushes = g_fake_xmem.flush_calls;
                    ID3D12CommandAllocator* allocator = nullptr;
                    ID3D12GraphicsCommandList* list = nullptr;
                    ID3D12CommandQueue* queue = nullptr;
                    ((ID3D12Device*)xstrict)->CreateCommandAllocator(
                        D3D12_COMMAND_LIST_TYPE_DIRECT, kIID_ID3D12CommandAllocator,
                        (void**)&allocator);
                    if (allocator) {
                        ((ID3D12Device*)xstrict)->CreateCommandList(
                            0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr,
                            kIID_ID3D12GraphicsCommandList, (void**)&list);
                    }
                    {
                        D3D12_COMMAND_QUEUE_DESC qd = {};
                        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
                        ((ID3D12Device*)xstrict)->CreateCommandQueue(
                            &qd, kIID_ID3D12CommandQueue, (void**)&queue);
                    }
                    if (list && queue) {
                        /* A root CBV by guest VA: legal to record without a PSO
                         * and it exercises the same VA translation. */
                        ((XboxRootSigFn)slot_of(list, 33))(list, root_cbv);
                        ((RootCbvFn)slot_of(list, 41))(list, 0, guest_va);
                        list->Close();
                        ID3D12CommandList* lists[] = { list };
                        queue->ExecuteCommandLists(1, lists);
                        check("placed: root CBV guest VA resolves and flushes the allocation",
                              g_fake_xmem.flush_calls > flushes &&
                              g_fake_xmem.last_flush_address == guest_va,
                              std::to_string(g_fake_xmem.flush_calls) + " vs " +
                              std::to_string(flushes));
                    }
                    if (queue) queue->Release();
                    if (list) list->Release();
                    if (allocator) allocator->Release();
                }
                if (placed) placed->Release();
                if (readback) readback->Release();
            }
            /* ReBAR / CPU-visible backend: no staging flush is issued. */
            {
                FakeXmemRange* range = fake_xmem_find(guest_va);
                int flushes_before = g_fake_xmem.flush_calls;
                if (range) {
                    range->backend = 2;
                    range->cpu_visible = 1;
                }
                D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(256,
                                                               D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                ID3D12Resource* placed = nullptr;
                ID3D12Resource* readback = create_buffer(
                    (ID3D12Device*)xstrict, D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE, 256, error);
                HRESULT hr = ((PlacedXFn)slot_of(xstrict, 44))(
                    xstrict, guest_va, &desc, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    nullptr, &kIID_ID3D12Resource, (void**)&placed);
                if (SUCCEEDED(hr) && placed && readback) {
                    D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
                    pd.pRootSignature = root;
                    pd.CS.pShaderBytecode = kComputeDxil;
                    pd.CS.BytecodeLength = kComputeDxilSize;
                    ID3D12PipelineState* pso = nullptr;
                    ((Slot1F0Fn)slot_of(xstrict, 62))(xstrict, &pd, nullptr, nullptr,
                                                      &kIID_ID3D12PipelineState,
                                                      (void**)&pso);
                    std::vector<uint8_t> out;
                    bool ok = pso && wrapper_run_placed_dispatch(xstrict, root, pso, placed,
                                                                 guest_va, readback, 256,
                                                                 out, error);
                    check("placed: CPU-visible (ReBAR) backend needs no staging flush",
                          ok && g_fake_xmem.flush_calls == flushes_before,
                          std::to_string(g_fake_xmem.flush_calls) + " vs " +
                          std::to_string(flushes_before));
                    if (pso) pso->Release();
                } else {
                    check("placed: CPU-visible backend fixture", false, hr_text(hr));
                }
                if (placed) placed->Release();
                if (readback) readback->Release();
                if (range) { range->backend = 1; range->cpu_visible = 0; }
            }
            ((IUnknown*)backing)->Release();
        }
    }

    /* ---- 3. PSO capture, translated-DXIL cache, miss dump --------------- */
    {
        std::string dump_dir;
        wrapper_make_dump_dir(dump_dir);
        devicex_proxy_set_dump_dir(xstrict, dump_dir.c_str());
        std::vector<uint8_t> accc = make_accc_container();
        D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
        pd.pRootSignature = root;
        pd.CS.pShaderBytecode = accc.data();
        pd.CS.BytecodeLength = accc.size();
        void* out = (void*)0x1;
        HRESULT hr = ((Slot1F0Fn)slot_of(xstrict, 62))(
            xstrict, &pd, nullptr, nullptr, &kIID_ID3D12PipelineState, &out);
        check("pso: a non-PC-consumable CS blob is refused (cache miss)",
              hr == E_NOTIMPL && out == nullptr, hr_text(hr));
        check("pso: miss dumped the shader, desc and manifest",
              wrapper_dump_count(dump_dir, ".shader.bin") >= 1 &&
              wrapper_dump_count(dump_dir, ".desc.bin") >= 1 &&
              wrapper_dump_count(dump_dir, ".json") >= 1);
        {
            uint32_t count = devicex_proxy_pso_count(xstrict);
            devicex_pso_record rec = {};
            rec.struct_size = sizeof(rec);
            bool have = count >= 1 && devicex_proxy_pso_get(xstrict, count - 1, &rec);
            check("pso: capture record carries the caller RVA and module",
                  have && rec.needs_translation == 1 && rec.caller_rva != 0 &&
                  std::strstr(rec.module, "test_") != nullptr, have ? rec.module : "none");
            check("pso: capture record carries the shader hash and dump path",
                  have && rec.shader_hash != 0 && rec.shader_size == accc.size() &&
                  rec.dump_path[0] != '\0');
        }
        {
            devicex_dxil_cache_entry entry = {};
            entry.shader_hash = devicex_shader_hash(accc.data(), accc.size());
            entry.replacement = kComputeDxil;
            entry.replacement_size = kComputeDxilSize;
            entry.label = "authored compute DXIL (test)";
            check("pso: translated-DXIL cache installed",
                  devicex_proxy_set_dxil_cache(xstrict, &entry, 1) == 1);
            ID3D12PipelineState* pso = nullptr;
            hr = ((Slot1F0Fn)slot_of(xstrict, 62))(
                xstrict, &pd, nullptr, nullptr, &kIID_ID3D12PipelineState, (void**)&pso);
            check("pso: cache hit substitutes the translated blob", SUCCEEDED(hr) && pso,
                  hr_text(hr));
            {
                uint32_t count = devicex_proxy_pso_count(xstrict);
                devicex_pso_record rec = {};
                rec.struct_size = sizeof(rec);
                bool have = count >= 1 && devicex_proxy_pso_get(xstrict, count - 1, &rec);
                devicex_stats st = {};
                st.struct_size = sizeof(devicex_stats);
                devicex_proxy_get_stats(xstrict, &st);
                check("pso: record marks the cache hit and the substitution is counted",
                      have && rec.cache_hit == 1 && st.psos_substituted >= 1);
            }
            if (pso) {
                /* The substituted PSO is a real compute PSO: dispatch it. */
                D3D12_RESOURCE_DESC desc = wrapper_buffer_desc(256,
                                                               D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
                ID3D12Resource* uav = nullptr;
                D3D12_HEAP_PROPERTIES heap = heap_props(D3D12_HEAP_TYPE_DEFAULT);
                ((ID3D12Device*)xstrict)->CreateCommittedResource(
                    &heap, D3D12_HEAP_FLAG_NONE, &desc,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS, nullptr, kIID_ID3D12Resource,
                    (void**)&uav);
                ID3D12Resource* readback = create_buffer(
                    (ID3D12Device*)xstrict, D3D12_HEAP_TYPE_READBACK,
                    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE, 256, error);
                if (uav && readback) {
                    std::vector<uint8_t> out_bytes;
                    bool ok = wrapper_run_placed_dispatch(xstrict, root, pso, uav,
                                                          0 /* no VA translation */, readback,
                                                          256, out_bytes, error);
                    /* With guest VA 0 the root UAV stays 0 (untranslated); the
                     * descriptor table path still drives the dispatch. */
                    check("pso: substituted PSO dispatches", ok, error);
                }
                if (readback) readback->Release();
                if (uav) uav->Release();
                pso->Release();
            }
            devicex_proxy_set_dxil_cache(xstrict, nullptr, 0);
        }
        {
            /* Diagnostic fallback: clearly labelled, compute-only, and never
             * counted as a rendered frame. */
            void* diag = make_proxy(raw, DEVICEX_FLAG_XBOX_ABI |
                                         DEVICEX_FLAG_DIAG_FALLBACK_SHADER);
            check("pso: diagnostic-fallback proxy created", diag != nullptr);
            if (diag) {
                devicex_proxy_set_host(diag, &host);
                devicex_proxy_set_dump_dir(diag, dump_dir.c_str());
                ID3D12PipelineState* pso = nullptr;
                hr = ((Slot1F0Fn)slot_of(diag, 62))(
                    diag, &pd, nullptr, nullptr, &kIID_ID3D12PipelineState, (void**)&pso);
                devicex_stats st = {};
                st.struct_size = sizeof(devicex_stats);
                devicex_proxy_get_stats(diag, &st);
                check("pso: diagnostic fallback builds a PSO and is counted separately",
                      SUCCEEDED(hr) && pso && st.diag_fallback_psos >= 1, hr_text(hr));
                check("pso: diagnostic fallback never counts as a rendered frame",
                      st.presents == 0 && st.diag_fallback_presents == 0);
                if (pso) pso->Release();
                devicex_proxy_destroy(diag);
            }
        }
        {
            /* Slot 10 (graphics PSO) has the same capture path. */
            std::vector<uint8_t> graphics(0x290, 0);
            const void* blob = accc.data();
            uint64_t blob_size = accc.size();
            std::memcpy(&graphics[8], &blob, sizeof(blob));
            std::memcpy(&graphics[16], &blob_size, sizeof(blob_size));
            std::memcpy(&graphics[0], &root, sizeof(root));
            void* out2 = (void*)0x1;
            HRESULT ghr = ((HRESULT (STDMETHODCALLTYPE*)(void*, const void*, const GUID*,
                                                         void**))slot_of(xstrict, 10))(
                xstrict, graphics.data(), &kIID_ID3D12PipelineState, &out2);
            check("pso: slot 10 graphics-PSO hook captures and refuses a non-PC blob",
                  ghr == E_NOTIMPL && out2 == nullptr, hr_text(ghr));
        }
        {
            /* Pipeline-state stream: the Xbox AS/MS tags collide with PC tags.
             * The stream is the self-describing {tag, size, payload} shape, one
             * 24-byte shader subobject. */
            unsigned char stream[24];
            std::memset(stream, 0, sizeof(stream));
            uint32_t tag = 24;      /* Xbox mesh shader */
            uint32_t size = 24;
            std::memcpy(stream, &tag, 4);
            std::memcpy(stream + 4, &size, 4);
            struct { uint64_t size_in_bytes; void* p_stream; } sd = {};
            sd.size_in_bytes = sizeof(stream);
            sd.p_stream = stream;
            void* out3 = (void*)0x1;
            HRESULT shr = ((CreatePsoStreamFn)slot_of(xstrict, 86))(
                xstrict, &sd, &kIID_ID3D12PipelineState, &out3);
            check("pso: stream tag 24 (Xbox mesh) refused", shr == E_NOTIMPL && out3 == nullptr,
                  hr_text(shr));
            tag = 26;               /* Xbox stencil extension */
            std::memcpy(stream, &tag, 4);
            out3 = nullptr;
            uint32_t refusals_before = devicex_proxy_refusals(xstrict);
            shr = ((CreatePsoStreamFn)slot_of(xstrict, 86))(
                xstrict, &sd, &kIID_ID3D12PipelineState, &out3);
            /* The extension is lowered to PC DEPTH_STENCIL1, so the proxy must
             * not take the old STRICT refusal path.  (The incomplete stream may
             * still be rejected by the real PC device; what matters is that the
             * proxy no longer refuses tag 26.) */
            check("pso: stream tag 26 (Xbox stencil) lowered, not refused",
                  shr != S_OK && out3 == nullptr &&
                      devicex_proxy_refusals(xstrict) == refusals_before,
                  hr_text(shr));
        }
    }

    /* ---- 4. DXBC MD5 recomputation -------------------------------------- */
    {
        /* RFC 1321 test vector first: proves the MD5 core before it is used on
         * a container. */
        static const uint8_t kAbc[16] = {
            0x90, 0x01, 0x50, 0x98, 0x3c, 0xd2, 0x4f, 0xb0,
            0xd6, 0x96, 0x3f, 0x7d, 0x28, 0xe1, 0x7f, 0x72
        };
        uint8_t digest[16];
        devicex_md5("abc", 3, digest);
        check("md5: RFC 1321 test vector \"abc\"", std::memcmp(digest, kAbc, 16) == 0);
        {
            std::vector<uint8_t> zeroed(kComputeDxil, kComputeDxil + kComputeDxilSize);
            std::memset(zeroed.data() + 4, 0, 16);
            devicex_md5(zeroed.data(), zeroed.size(), digest);
            uint8_t computed[16];
            check("md5: devicex_dxbc_md5 is MD5 over the container with 4..20 zeroed",
                  devicex_dxbc_md5(kComputeDxil, kComputeDxilSize, computed) == 1 &&
                  std::memcmp(computed, digest, 16) == 0);
        }
        {
            std::vector<uint8_t> copy(kComputeDxil, kComputeDxil + kComputeDxilSize);
            uint8_t stored_before[16];
            uint8_t after[16];
            std::memcpy(stored_before, copy.data() + 4, 16);
            copy[copy.size() - 1] ^= 0x5A;
            check("md5: rehash after a patch rewrites the checksum",
                  devicex_dxbc_rehash(copy.data(), copy.size()) == 1 &&
                  std::memcmp(copy.data() + 4, stored_before, 16) != 0 &&
                  devicex_dxbc_md5(copy.data(), copy.size(), after) == 1 &&
                  std::memcmp(after, copy.data() + 4, 16) == 0);
            {
                std::vector<uint8_t> again = copy;
                check("md5: rehash is idempotent",
                      devicex_dxbc_rehash(again.data(), again.size()) == 1 &&
                      std::memcmp(again.data(), copy.data(), copy.size()) == 0);
            }
            {
                std::vector<uint8_t> not_dxbc(64, 0x11);
                check("md5: a non-DXBC blob is rejected",
                      devicex_dxbc_md5(not_dxbc.data(), not_dxbc.size(), after) == 0 &&
                      devicex_dxbc_rehash(not_dxbc.data(), not_dxbc.size()) == 0);
            }
        }
        {
            /* The proxy masks Xbox flags and rehashes the blob it forwards. */
            D3D12_ROOT_SIGNATURE_DESC rd = {};
            ID3DBlob* sig = nullptr;
            if (SUCCEEDED(D3D12SerializeRootSignature(&rd, D3D_ROOT_SIGNATURE_VERSION_1,
                                                      &sig, nullptr)) && sig) {
                std::vector<uint8_t> blob((uint8_t*)sig->GetBufferPointer(),
                                          (uint8_t*)sig->GetBufferPointer() +
                                              sig->GetBufferSize());
                sig->Release();
                uint32_t count = 0;
                std::memcpy(&count, &blob[28], 4);
                for (uint32_t i = 0; i < count; i++) {
                    uint32_t off = 0;
                    std::memcpy(&off, &blob[32 + i * 4], 4);
                    if (!std::memcmp(&blob[off], "RTS0", 4)) {
                        uint32_t flags = 0x03000000;
                        std::memcpy(&blob[off + 8 + 20], &flags, 4);
                    }
                }
                void* out = nullptr;
                HRESULT hr = ((ID3D12Device*)xprobe)->CreateRootSignature(
                    0, blob.data(), blob.size(), kIID_ID3D12RootSignature, &out);
                check("md5: PROBE masks the Xbox root-signature flags and accepts",
                      SUCCEEDED(hr) && out != nullptr, hr_text(hr));
                if (out) ((IUnknown*)out)->Release();
            }
        }
    }

    run_presentx_checks(xstrict, xprobe, xnohost, raw);

    /* ---- 6. stats ------------------------------------------------------ */
    {
        devicex_stats st = {};
        st.struct_size = sizeof(st);
        int have = devicex_proxy_get_stats(xstrict, &st);
        std::string detail = std::to_string(st.children_wrapped) + " wrappers, " +
                             std::to_string(st.placed_resources) + " placed, " +
                             std::to_string(st.psos_captured) + " PSOs, " +
                             std::to_string(st.xmem_flushes) + " flushes";
        check("stats: version 2 record readable",
              have && st.version == DEVICEX_STATS_VERSION && st.children_wrapped >= 6,
              detail);
        devicex_stats old = {};
        old.struct_size = 48;   /* a caller built against version 1 */
        check("stats: a version-1 sized record is still filled",
              devicex_proxy_get_stats(xstrict, &old) && old.version == DEVICEX_STATS_VERSION &&
              old.children_adapted >= 6);
    }

    g_wrapper_checks_count = g_checks - g_wrapper_checks_start;
    /* Boot-shape checks (GTA V Series X Enhanced): allocator slot 9, list
     * QueryInterface and the >1,344-object / >1,024-record scale. */
    run_boot_scale_checks_entry(xstrict, raw);

    devicex_proxy_destroy(xstrict);
    devicex_proxy_destroy(xprobe);
    devicex_proxy_destroy(xnohost);
    root->Release();
    root_cbv->Release();
    std::printf("  -- COM wrapper / XMem / PSO / PresentX checks: %d --\n",
                g_wrapper_checks_count);
}
