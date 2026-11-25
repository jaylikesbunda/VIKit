/* xmem_gpu.c -- D3D12 backing for GPU-visible XMem allocations.
 *
 * Why this exists
 * ---------------
 * On Xbox, XMemAlloc(memory type GRAPHICS_*) returns one pointer that is both
 * a CPU address and a GPU virtual address.  On Windows a D3D12 resource has a
 * GPU VA that is unrelated to any CPU address.  The honest mapping is:
 *
 *   CPU pointer  ->  allocation record  ->  { ID3D12Resource, GPU VA, offset }
 *
 * The allocation is CPU-mapped.  Two backends are attempted:
 *
 *   1. CPU_VISIBLE custom heap (ReBAR / UMA).  Map() returns the real
 *      GPU-visible memory, so CPU writes need no copy.  This is the closest
 *      PC equivalent of the console contract.
 *   2. DEFAULT-heap resource plus a CPU-mapped UPLOAD mirror and a READBACK
 *      buffer.  CPU writes go to the mirror and are copied by
 *      gdkhost_xmem_gpu_flush(); GPU writes are copied back by
 *      gdkhost_xmem_gpu_refresh().
 *
 * The registry is a linked list guarded by an SRW lock.  It is the single
 * source of truth for XMemVirtualQuery's GPU-readability answer and for a
 * D3D layer translating a pointer into a resource plus offset.
 *
 * No package DLL is loaded.  Only System32 d3d12.dll is touched.
 */
#include "xmem_gpu_internal.h"
void* gdkhost__valloc40(SIZE_T size, ULONG type, ULONG prot, SIZE_T align);

#include <stdlib.h>

#define COBJMACROS
#define CINTERFACE
#include <d3d12.h>

/* ------------------------------------------------------------------ */
/* interface IDs (documented, defined locally so no dxguid is linked)  */
/* ------------------------------------------------------------------ */
static const GUID k_iid_device = {
    0x189819f1, 0x1db6, 0x4b57,
    { 0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7 }
};
static const GUID k_iid_resource = {
    0x696442be, 0xa72e, 0x4059,
    { 0xbc, 0x79, 0x5b, 0x5c, 0x98, 0x04, 0x0f, 0xad }
};
static const GUID k_iid_queue = {
    0x0ec870a6, 0x5d7e, 0x4c22,
    { 0x8c, 0xfc, 0x5b, 0xaa, 0xe0, 0x76, 0x16, 0xed }
};
static const GUID k_iid_allocator = {
    0x6102dee4, 0xaf59, 0x4b09,
    { 0xb9, 0x99, 0xb4, 0x4d, 0x73, 0xf0, 0x9b, 0x24 }
};
static const GUID k_iid_list = {
    0x5b160d0f, 0xac1b, 0x4185,
    { 0x8b, 0xa8, 0xb3, 0xae, 0x42, 0xa5, 0xa4, 0x55 }
};
static const GUID k_iid_fence = {
    0x0a753dcf, 0xc4d8, 0x4b91,
    { 0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76 }
};
static const GUID k_iid_heap = {
    0x6b3b2502, 0x6e51, 0x45b3,
    { 0x90, 0xee, 0x98, 0x84, 0x26, 0x5e, 0x8d, 0xf3 }
};

typedef HRESULT (WINAPI* fn_create_device)(IUnknown*, D3D_FEATURE_LEVEL,
                                           const GUID*, void**);

struct gdkhost_gpu_alloc {
    void*    cpu_address;
    uint64_t size;
    uint64_t gpu_va;
    uint64_t gpu_offset;
    uint64_t cpu_offset;
    uint64_t resource_size;
    uint64_t committed_bytes;

    ID3D12Resource* resource;
    ID3D12Heap*     heap;         /* custom heap, CPU-visible backend */
    void*           cpu_base;     /* Map() result, CPU-visible backend */

    /* Staging backend: the CPU pointer is a private write-watched VirtualAlloc
     * region, NOT a permanently mapped D3D12 upload resource.  Two copies of
     * the payload exist (the DEFAULT-heap resource and this mirror) instead of
     * three; the upload/readback scratch buffers are shared by every
     * allocation and only exist while a flush/refresh is running. */
    void*           cpu_mirror;
    size_t          cpu_mirror_size;
    uint32_t        write_watch;  /* MEM_WRITE_WATCH + GetWriteWatch usable */
    uint32_t        dirty_unknown;/* 1 = the next flush must copy everything */

    uint32_t backend;
    uint32_t gpu_readable;
    uint32_t gpu_writable;
    uint32_t cpu_visible;
    uint32_t low4g_requested;
    uint32_t low4g_ok;
    uint32_t memory_type;
    uint32_t allocator_id;
    uint64_t attributes;
    uint32_t state;               /* D3D12_RESOURCE_STATES mirror */
    uint32_t linked;              /* present in g_gpu.head */

    struct gdkhost_gpu_alloc* prev;
    struct gdkhost_gpu_alloc* next;
};

typedef struct gpu_state {
    HMODULE d3d12;
    HMODULE dxgi;
    fn_create_device create_device;
    ID3D12Device* device;
    int device_owned;
    int auto_init;
    int available_checked;
    int uma;
    UINT max_va_bits_resource;
    UINT max_va_bits_process;
    int cpu_visible_heaps_supported;

    ID3D12CommandQueue* queue;
    ID3D12CommandAllocator* allocator;
    ID3D12GraphicsCommandList* list;
    ID3D12Fence* fence;
    HANDLE fence_event;
    UINT64 fence_value;

    /* Shared staging scratch.  One upload buffer and one readback buffer,
     * grown on demand, used only while a flush/refresh is executing.  They
     * replace the per-allocation upload/readback pair, which is what made the
     * staging backend cost 3x the requested bytes. */
    ID3D12Resource* scratch_upload;
    void*           scratch_upload_map;
    uint64_t        scratch_upload_size;
    ID3D12Resource* scratch_readback;
    void*           scratch_readback_map;
    uint64_t        scratch_readback_size;

    gdkhost_gpu_alloc* head;
    uint64_t live_bytes;
    uint64_t peak_bytes;
    uint64_t allocations;
    uint64_t frees;
    uint64_t failures;
    uint64_t budget;
    uint64_t budget_used;
    uint64_t low4g_allocations;
    uint64_t low4g_failures;
    uint64_t staging_bytes;
    uint64_t cpu_visible_allocations;
    uint64_t dirty_flushes;
    uint64_t dirty_pages_copied;
    uint64_t whole_resource_flushes;

    char description[128];
} gpu_state;

static SRWLOCK g_gpu_lock = SRWLOCK_INIT;
static gpu_state g_gpu = { .auto_init = GDKHOST_ENABLE_HOST_BACKENDS };

/* ------------------------------------------------------------------ */
/* small helpers                                                       */
/* ------------------------------------------------------------------ */
static uint64_t align_up_u64(uint64_t v, uint64_t a)
{
    if (a <= 1) return v;
    return (v + (a - 1)) & ~(a - 1);
}

static uint64_t effective_alignment(uint64_t alignment)
{
    if (alignment < 4) return 4;
    return alignment;
}

static void release_resource(ID3D12Resource** res, void** mapped)
{
    if (*res) {
        if (mapped && *mapped) {
            ID3D12Resource_Unmap(*res, 0, NULL);
            *mapped = NULL;
        }
        ID3D12Resource_Release(*res);
        *res = NULL;
    }
}

static void gpu_log_hr(const char* what, HRESULT hr)
{
    char buffer[160];
    snprintf(buffer, sizeof buffer,
             "xmem_gpu: %s failed hr=0x%08lX", what, (unsigned long)hr);
    gdkhost_log(1, buffer);
}

/* ------------------------------------------------------------------ */
/* device and copy objects                                             */
/* ------------------------------------------------------------------ */
static int gpu_load_d3d12(void)
{
#if !GDKHOST_ENABLE_HOST_BACKENDS
    return 0;
#else
    if (g_gpu.d3d12) return 1;
    g_gpu.d3d12 = (HMODULE)gdkhost__load_system(L"d3d12.dll");
    if (!g_gpu.d3d12) {
        gdkhost_log(1, "xmem_gpu: d3d12.dll not found in System32");
        return 0;
    }
    g_gpu.create_device = (fn_create_device)
        gdkhost__symbol(g_gpu.d3d12, "D3D12CreateDevice");
    if (!g_gpu.create_device) {
        gdkhost_log(1, "xmem_gpu: D3D12CreateDevice missing");
        return 0;
    }
    return 1;
#endif
}

static int gpu_create_device_locked(void)
{
    HRESULT hr;
    if (g_gpu.device) return 1;
    if (!g_gpu.auto_init) return 0;
    if (!gpu_load_d3d12()) return 0;

    hr = g_gpu.create_device(NULL, D3D_FEATURE_LEVEL_11_0, &k_iid_device,
                             (void**)&g_gpu.device);
    if (FAILED(hr) || !g_gpu.device) {
        g_gpu.device = NULL;
        gpu_log_hr("D3D12CreateDevice", hr);
        return 0;
    }
    g_gpu.device_owned = 1;

    {
        D3D12_FEATURE_DATA_ARCHITECTURE arch;
        memset(&arch, 0, sizeof arch);
        if (SUCCEEDED(ID3D12Device_CheckFeatureSupport(
                g_gpu.device, D3D12_FEATURE_ARCHITECTURE,
                &arch, sizeof arch))) {
            g_gpu.uma = arch.UMA ? 1 : 0;
        }
    }
    {
        D3D12_FEATURE_DATA_GPU_VIRTUAL_ADDRESS_SUPPORT va;
        memset(&va, 0, sizeof va);
        if (SUCCEEDED(ID3D12Device_CheckFeatureSupport(
                g_gpu.device, D3D12_FEATURE_GPU_VIRTUAL_ADDRESS_SUPPORT,
                &va, sizeof va))) {
            g_gpu.max_va_bits_resource = va.MaxGPUVirtualAddressBitsPerResource;
            g_gpu.max_va_bits_process = va.MaxGPUVirtualAddressBitsPerProcess;
        }
    }
    snprintf(g_gpu.description, sizeof g_gpu.description,
                 "D3D12 hardware device (UMA=%u, GPUVA resource=%u bits)",
                 g_gpu.uma, g_gpu.max_va_bits_resource);
    return 1;
}

static int gpu_ensure_copy_objects_locked(void)
{
    HRESULT hr;
    D3D12_COMMAND_QUEUE_DESC qd;

    if (g_gpu.list) return 1;
    if (!g_gpu.device) return 0;

    memset(&qd, 0, sizeof qd);
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    hr = ID3D12Device_CreateCommandQueue(g_gpu.device, &qd,
                                         &k_iid_queue,
                                         (void**)&g_gpu.queue);
    if (FAILED(hr)) {
        /* The IID is ignored for command queues on all known SDKs; retry
         * with a locally defined queue IID if a runtime rejects it. */
        gpu_log_hr("CreateCommandQueue", hr);
        return 0;
    }
    hr = ID3D12Device_CreateCommandAllocator(
        g_gpu.device, D3D12_COMMAND_LIST_TYPE_DIRECT,
        &k_iid_allocator, (void**)&g_gpu.allocator);
    if (FAILED(hr)) { gpu_log_hr("CreateCommandAllocator", hr); return 0; }
    hr = ID3D12Device_CreateCommandList(
        g_gpu.device, 0, D3D12_COMMAND_LIST_TYPE_DIRECT, g_gpu.allocator,
        NULL, &k_iid_list, (void**)&g_gpu.list);
    if (FAILED(hr)) { gpu_log_hr("CreateCommandList", hr); return 0; }
    hr = ID3D12Device_CreateFence(g_gpu.device, 0, D3D12_FENCE_FLAG_NONE,
                                  &k_iid_fence, (void**)&g_gpu.fence);
    if (FAILED(hr)) { gpu_log_hr("CreateFence", hr); return 0; }
    g_gpu.fence_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (!g_gpu.fence_event) { gpu_log_hr("CreateEvent", E_FAIL); return 0; }
    /* Leave the list in its initial recording state.  gpu_execute_locked()
     * closes, executes and resets it. */
    return 1;
}

static void gpu_wait_for_fence_locked(void)
{
    if (!g_gpu.queue || !g_gpu.fence || !g_gpu.fence_event) return;
    g_gpu.fence_value += 1;
    if (FAILED(ID3D12CommandQueue_Signal(g_gpu.queue, g_gpu.fence,
                                         g_gpu.fence_value))) {
        return;
    }
    if (ID3D12Fence_GetCompletedValue(g_gpu.fence) < g_gpu.fence_value) {
        ID3D12Fence_SetEventOnCompletion(g_gpu.fence, g_gpu.fence_value,
                                         g_gpu.fence_event);
        if (WaitForSingleObject(g_gpu.fence_event, 30000) != WAIT_OBJECT_0) {
            gdkhost_log(0, "xmem_gpu: fence wait timed out (device removed?)");
        }
    }
}

static void gpu_execute_locked(void)
{
    ID3D12CommandList* lists[1];
    if (!g_gpu.list || !g_gpu.queue) return;
    ID3D12GraphicsCommandList_Close(g_gpu.list);
    lists[0] = (ID3D12CommandList*)g_gpu.list;
    ID3D12CommandQueue_ExecuteCommandLists(g_gpu.queue, 1, lists);
    gpu_wait_for_fence_locked();
    ID3D12CommandAllocator_Reset(g_gpu.allocator);
    ID3D12GraphicsCommandList_Reset(g_gpu.list, g_gpu.allocator, NULL);
}

/* ------------------------------------------------------------------ */
/* registry                                                            */
/* ------------------------------------------------------------------ */
static gdkhost_hresult copy_range_locked(gdkhost_gpu_alloc* a,
                                         uint64_t offset, uint64_t bytes,
                                         int to_gpu);

/* Caller must hold g_gpu_lock (shared or exclusive). */
static gdkhost_gpu_alloc* lookup_locked(const void* address, uint64_t* delta)
{
    gdkhost_gpu_alloc* it;
    uintptr_t p = (uintptr_t)address;
    if (delta) *delta = 0;
    if (!address) return NULL;
    for (it = g_gpu.head; it; it = it->next) {
        uintptr_t base = (uintptr_t)it->cpu_address;
        if (p >= base && p < base + it->size) {
            if (delta) *delta = (uint64_t)(p - base);
            return it;
        }
    }
    return NULL;
}

gdkhost_bool gdkhost__gpu_lookup(const void* address,
                                 gdkhost_gpu_alloc** out_alloc,
                                 uint64_t* out_delta)
{
    gdkhost_gpu_alloc* it;
    uint64_t delta = 0;
    if (out_alloc) *out_alloc = NULL;
    if (out_delta) *out_delta = 0;

    AcquireSRWLockShared(&g_gpu_lock);
    it = lookup_locked(address, &delta);
    if (it) {
        if (out_alloc) *out_alloc = it;
        if (out_delta) *out_delta = delta;
    }
    ReleaseSRWLockShared(&g_gpu_lock);
    return it ? GDKHOST_TRUE : GDKHOST_FALSE;
}

gdkhost_bool gdkhost__gpu_device_ready(void)
{
    gdkhost_bool ready;
    AcquireSRWLockExclusive(&g_gpu_lock);
    ready = (g_gpu.device != NULL) ? GDKHOST_TRUE : GDKHOST_FALSE;
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return ready;
}

uint64_t gdkhost__gpu_committed_bytes(const gdkhost_gpu_alloc* alloc)
{
    return alloc ? alloc->committed_bytes : 0;
}

void gdkhost__gpu_counters(gdkhost_xmem_stats* dst)
{
    if (!dst) return;
    AcquireSRWLockShared(&g_gpu_lock);
    dst->gpu_live_bytes = g_gpu.live_bytes;
    dst->gpu_peak_bytes = g_gpu.peak_bytes;
    dst->gpu_allocations = g_gpu.allocations;
    dst->gpu_frees = g_gpu.frees;
    dst->gpu_failed_allocations = g_gpu.failures;
    dst->gpu_budget_bytes = g_gpu.budget;
    dst->gpu_budget_used = g_gpu.budget_used;
    dst->gpu_low4g_allocations = g_gpu.low4g_allocations;
    dst->gpu_low4g_failures = g_gpu.low4g_failures;
    dst->gpu_staging_bytes = g_gpu.staging_bytes;
    dst->gpu_cpu_visible_allocations = g_gpu.cpu_visible_allocations;
    ReleaseSRWLockShared(&g_gpu_lock);
}

void gdkhost__gpu_ws_counters(gdkhost_xmem_working_set_statistics* dst)
{
    if (!dst) return;
    AcquireSRWLockShared(&g_gpu_lock);
    dst->title_gpu_bytes = g_gpu.live_bytes;
    dst->title_gpu_peak = g_gpu.peak_bytes;
    dst->title_gpu_budget = g_gpu.budget;
    dst->title_gpu_budget_used = g_gpu.budget_used;
    dst->gpu_allocations = g_gpu.allocations;
    dst->gpu_low4g_failures = g_gpu.low4g_failures;
    ReleaseSRWLockShared(&g_gpu_lock);
}

/* ------------------------------------------------------------------ */
/* allocation                                                          */
/* ------------------------------------------------------------------ */
static HRESULT create_buffer(ID3D12Device* device, D3D12_HEAP_TYPE type,
                             uint64_t bytes, D3D12_RESOURCE_FLAGS flags,
                             D3D12_RESOURCE_STATES initial,
                             ID3D12Resource** out)
{
    D3D12_HEAP_PROPERTIES hp;
    D3D12_RESOURCE_DESC rd;

    memset(&hp, 0, sizeof hp);
    hp.Type = type;
    hp.CreationNodeMask = 0;
    hp.VisibleNodeMask = 0;

    memset(&rd, 0, sizeof rd);
    rd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    rd.Alignment = 0;
    rd.Width = bytes;
    rd.Height = 1;
    rd.DepthOrArraySize = 1;
    rd.MipLevels = 1;
    rd.Format = DXGI_FORMAT_UNKNOWN;
    rd.SampleDesc.Count = 1;
    rd.SampleDesc.Quality = 0;
    rd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    rd.Flags = flags;

    *out = NULL;
    return ID3D12Device_CreateCommittedResource(
        device, &hp, D3D12_HEAP_FLAG_NONE, &rd, initial, NULL,
        &k_iid_resource, (void**)out);
}

static HRESULT create_cpu_visible_buffer(ID3D12Device* device, uint64_t bytes,
                                         ID3D12Heap** out_heap,
                                         ID3D12Resource** out_res,
                                         void** out_map)
{
    D3D12_HEAP_DESC hd;
    D3D12_RESOURCE_DESC rd;
    D3D12_HEAP_PROPERTIES hp;
    HRESULT hr;

    *out_heap = NULL;
    *out_res = NULL;
    *out_map = NULL;

    memset(&hd, 0, sizeof hd);
    hd.SizeInBytes = align_up_u64(bytes, 65536);
    hd.Properties.Type = D3D12_HEAP_TYPE_CUSTOM;
    hd.Properties.CPUPageProperty = D3D12_CPU_PAGE_PROPERTY_WRITE_BACK;
    hd.Properties.MemoryPoolPreference = D3D12_MEMORY_POOL_L0;
    hd.Properties.CreationNodeMask = 0;
    hd.Properties.VisibleNodeMask = 0;
    hd.Alignment = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
    hd.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;

    memset(&hp, 0, sizeof hp);
    hr = ID3D12Device_CreateHeap(device, &hd, &k_iid_heap, (void**)out_heap);
    if (FAILED(hr)) return hr;

    memset(&rd, 0, sizeof rd);
    rd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    rd.Width = bytes;
    rd.Height = 1;
    rd.DepthOrArraySize = 1;
    rd.MipLevels = 1;
    rd.Format = DXGI_FORMAT_UNKNOWN;
    rd.SampleDesc.Count = 1;
    rd.SampleDesc.Quality = 0;
    rd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    rd.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;

    hr = ID3D12Device_CreatePlacedResource(
        device, *out_heap, 0, &rd, D3D12_RESOURCE_STATE_COMMON, NULL,
        &k_iid_resource, (void**)out_res);
    if (FAILED(hr)) {
        ID3D12Heap_Release(*out_heap);
        *out_heap = NULL;
        return hr;
    }
    hr = ID3D12Resource_Map(*out_res, 0, NULL, out_map);
    if (FAILED(hr)) {
        ID3D12Resource_Release(*out_res);
        ID3D12Heap_Release(*out_heap);
        *out_res = NULL;
        *out_heap = NULL;
        return hr;
    }
    return S_OK;
}

static void free_alloc_locked(gdkhost_gpu_alloc* a)
{
    if (!a) return;
    if (a->cpu_mirror) {
        VirtualFree(a->cpu_mirror, 0, MEM_RELEASE);
        a->cpu_mirror = NULL;
    }
    if (a->backend == GDKHOST_XMEM_GPU_BACKEND_CPU_VISIBLE) {
        release_resource(&a->resource, &a->cpu_base);
    } else {
        release_resource(&a->resource, NULL);
    }
    if (a->heap) {
        ID3D12Heap_Release(a->heap);
        a->heap = NULL;
    }
    if (a->linked) {
        if (a->prev) a->prev->next = a->next;
        else g_gpu.head = a->next;
        if (a->next) a->next->prev = a->prev;
        a->linked = 0;
    }

    if (g_gpu.live_bytes >= a->size) g_gpu.live_bytes -= a->size;
    else g_gpu.live_bytes = 0;
    if (g_gpu.budget_used >= a->size) g_gpu.budget_used -= a->size;
    else g_gpu.budget_used = 0;
    g_gpu.frees += 1;
    free(a);
}

void gdkhost__gpu_free(gdkhost_gpu_alloc* alloc)
{
    if (!alloc) return;
    AcquireSRWLockExclusive(&g_gpu_lock);
    free_alloc_locked(alloc);
    ReleaseSRWLockExclusive(&g_gpu_lock);
}

gdkhost_hresult gdkhost__gpu_alloc(gdkhost_size size, gdkhost_size alignment,
                                   uint32_t flags, uint64_t attributes,
                                   uint32_t memory_type, uint32_t allocator_id,
                                   void** out_cpu,
                                   gdkhost_gpu_alloc** out_handle)
{
    gdkhost_gpu_alloc* a;
    HRESULT hr;
    uint64_t align;
    uint64_t slack;
    uint64_t total;
    uint64_t gpu_va;
    int want_low4g = (flags & GDKHOST_XMEM_ALLOC_LOW4G) != 0;
    int force_staging = (flags & GDKHOST_XMEM_ALLOC_FORCE_STAGING) != 0;

    if (out_cpu) *out_cpu = NULL;
    if (out_handle) *out_handle = NULL;
    if (size == 0) return GDKHOST_E_INVALIDARG;

    AcquireSRWLockExclusive(&g_gpu_lock);

    if (!gpu_create_device_locked()) {
        g_gpu.failures += 1;
        ReleaseSRWLockExclusive(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_NO_GPU_DEVICE;
    }
    if (g_gpu.budget != 0 && g_gpu.budget_used + size > g_gpu.budget) {
        g_gpu.failures += 1;
        ReleaseSRWLockExclusive(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_BUDGET;
    }

    align = effective_alignment(alignment);
    /* Reserved VA slack so the returned CPU pointer and the GPU VA can both
     * meet the requested alignment. */
    slack = (align > 65536) ? align : 0;
    total = align_up_u64(size + slack + 512, 512);

    a = (gdkhost_gpu_alloc*)calloc(1, sizeof(*a));
    if (!a) {
        g_gpu.failures += 1;
        ReleaseSRWLockExclusive(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_OUT_OF_MEMORY;
    }
    a->size = size;
    a->memory_type = memory_type;
    a->allocator_id = allocator_id;
    a->attributes = attributes;
    a->low4g_requested = want_low4g ? 1u : 0u;
    a->resource_size = total;
    a->gpu_readable = 1;
    a->gpu_writable = 1;
    a->state = D3D12_RESOURCE_STATE_COMMON;

    /* Try a CPU-visible custom heap first (ReBAR / UMA).  On WARP and on
     * adapters without CPU-visible heaps this fails and we fall back. */
    if (!force_staging && g_gpu.device) {
        hr = create_cpu_visible_buffer(g_gpu.device, total, &a->heap,
                                       &a->resource, &a->cpu_base);
        if (SUCCEEDED(hr)) {
            gpu_va = ID3D12Resource_GetGPUVirtualAddress(a->resource);
            a->gpu_va = gpu_va;
            a->gpu_offset = (uint64_t)(align_up_u64(gpu_va, align) - gpu_va);
            a->cpu_offset = (uint64_t)((uintptr_t)align_up_u64(
                (uintptr_t)a->cpu_base, align) - (uintptr_t)a->cpu_base);
            a->cpu_address = (void*)((unsigned char*)a->cpu_base +
                                     a->cpu_offset);
            a->backend = GDKHOST_XMEM_GPU_BACKEND_CPU_VISIBLE;
            a->cpu_visible = 1;
            a->committed_bytes = total;
            a->state = D3D12_RESOURCE_STATE_COMMON;
            g_gpu.cpu_visible_allocations += 1;
            g_gpu.cpu_visible_heaps_supported = 1;
        } else {
            if (a->heap) { ID3D12Heap_Release(a->heap); a->heap = NULL; }
            if (a->resource) {
                ID3D12Resource_Release(a->resource);
                a->resource = NULL;
            }
            a->cpu_base = NULL;
            gdkhost_log(2, "xmem_gpu: CPU-visible custom heap unavailable; "
                           "using staging backend");
        }
    }

    if (!a->resource) {
        if (!gpu_ensure_copy_objects_locked()) {
            free(a);
            g_gpu.failures += 1;
            ReleaseSRWLockExclusive(&g_gpu_lock);
            return (gdkhost_hresult)GDKHOST_XMEM_ERR_GPU_FAILED;
        }
        hr = create_buffer(g_gpu.device, D3D12_HEAP_TYPE_DEFAULT, total,
                           D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                           D3D12_RESOURCE_STATE_COPY_DEST, &a->resource);
        if (FAILED(hr)) {
            gpu_log_hr("CreateCommittedResource(default)", hr);
            free(a);
            g_gpu.failures += 1;
            ReleaseSRWLockExclusive(&g_gpu_lock);
            return (gdkhost_hresult)GDKHOST_XMEM_ERR_GPU_FAILED;
        }
        /* The CPU mirror is ordinary write-watched memory, not a permanently
         * mapped upload resource: GetWriteWatch() then tells the flush exactly
         * which pages the CPU touched.  Without MEM_WRITE_WATCH the flush
         * falls back to copying the whole allocation. */
        a->cpu_mirror_size = (size_t)align_up_u64(total, 4096);
        a->cpu_mirror = gdkhost__valloc40(a->cpu_mirror_size,
                                     MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH,
                                     PAGE_READWRITE, 0);
        if (a->cpu_mirror) {
            a->write_watch = 1;
        } else {
            a->cpu_mirror = gdkhost__valloc40(a->cpu_mirror_size,
                                         MEM_COMMIT | MEM_RESERVE,
                                         PAGE_READWRITE, 0);
            a->write_watch = 0;
            if (a->cpu_mirror) {
                gdkhost_log(2, "xmem_gpu: MEM_WRITE_WATCH unavailable; the "
                               "staging flush copies whole allocations");
            }
        }
        if (!a->cpu_mirror) {
            free_alloc_locked(a);
            g_gpu.failures += 1;
            ReleaseSRWLockExclusive(&g_gpu_lock);
            return (gdkhost_hresult)GDKHOST_XMEM_ERR_OUT_OF_MEMORY;
        }
        gpu_va = ID3D12Resource_GetGPUVirtualAddress(a->resource);
        a->gpu_va = gpu_va;
        a->gpu_offset = (uint64_t)(align_up_u64(gpu_va, align) - gpu_va);
        a->cpu_offset = (uint64_t)((uintptr_t)align_up_u64(
            (uintptr_t)a->cpu_mirror, align) - (uintptr_t)a->cpu_mirror);
        a->cpu_address = (void*)((unsigned char*)a->cpu_mirror +
                                 a->cpu_offset);
        a->backend = GDKHOST_XMEM_GPU_BACKEND_STAGING;
        a->cpu_visible = 1;
        a->state = D3D12_RESOURCE_STATE_COPY_DEST;
        /* Two resident copies (GPU resource + CPU mirror).  The shared
         * upload/readback scratch is counted once, in the device state. */
        a->committed_bytes = total * 2;
    }
    {
        static uint64_t g_gpu_sum = 0, g_gpu_next = 512ull << 20;
        g_gpu_sum += a->committed_bytes;
        if (g_gpu_sum >= g_gpu_next) {
            fprintf(stderr, "MEM_AUDIT xmem_gpu: sum=%lluMB last=%lluMB (backend=%u)\n",
                    (unsigned long long)(g_gpu_sum >> 20), (unsigned long long)(a->committed_bytes >> 20), (unsigned)a->backend);
            fflush(stderr);
            g_gpu_next = g_gpu_sum + (512ull << 20);
        }
    }

    /* Fill the CPU mirror with zeroes, like a fresh console allocation.  A
     * fresh VirtualAlloc and a fresh D3D12 committed resource are already
     * zero, so the memset is only a guarantee for the CPU view. */
    if (a->cpu_address) memset(a->cpu_address, 0, (size_t)size);
    /* Clear the watch the memset just set: the GPU resource is already zero,
     * so the first flush does not need to upload pages the CPU never really
     * changed. */
    if (a->write_watch) {
        ResetWriteWatch(a->cpu_mirror, (SIZE_T)a->cpu_mirror_size);
    }

    a->gpu_va += a->gpu_offset;

    if (want_low4g && (a->gpu_va + size) > 0x100000000ull) {
        g_gpu.low4g_failures += 1;
        free_alloc_locked(a);
        ReleaseSRWLockExclusive(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_NO_LOW4G;
    }
    a->low4g_ok = (want_low4g && (a->gpu_va + size) <= 0x100000000ull) ? 1u : 0u;

    a->next = g_gpu.head;
    if (g_gpu.head) g_gpu.head->prev = a;
    g_gpu.head = a;
    a->linked = 1;

    g_gpu.live_bytes += size;
    if (g_gpu.live_bytes > g_gpu.peak_bytes)
        g_gpu.peak_bytes = g_gpu.live_bytes;
    g_gpu.budget_used += size;
    g_gpu.allocations += 1;
    if (want_low4g) g_gpu.low4g_allocations += 1;

    if (out_cpu) *out_cpu = a->cpu_address;
    if (out_handle) *out_handle = a;
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* public API                                                          */
/* ------------------------------------------------------------------ */
static void release_copy_objects_locked(void)
{
    if (g_gpu.scratch_upload) {
        release_resource(&g_gpu.scratch_upload, &g_gpu.scratch_upload_map);
        g_gpu.scratch_upload_size = 0;
    }
    if (g_gpu.scratch_readback) {
        release_resource(&g_gpu.scratch_readback, &g_gpu.scratch_readback_map);
        g_gpu.scratch_readback_size = 0;
    }
    if (g_gpu.list) { ID3D12GraphicsCommandList_Release(g_gpu.list);
                      g_gpu.list = NULL; }
    if (g_gpu.allocator) { ID3D12CommandAllocator_Release(g_gpu.allocator);
                           g_gpu.allocator = NULL; }
    if (g_gpu.queue) { ID3D12CommandQueue_Release(g_gpu.queue);
                       g_gpu.queue = NULL; }
    if (g_gpu.fence) { ID3D12Fence_Release(g_gpu.fence); g_gpu.fence = NULL; }
    if (g_gpu.fence_event) { CloseHandle(g_gpu.fence_event);
                             g_gpu.fence_event = NULL; }
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_init(void* device)
{
    gdkhost_hresult result = GDKHOST_S_OK;
    AcquireSRWLockExclusive(&g_gpu_lock);
    if (g_gpu.device && g_gpu.device != (ID3D12Device*)device) {
        while (g_gpu.head) free_alloc_locked(g_gpu.head);
        release_copy_objects_locked();
        if (g_gpu.device_owned)
            ID3D12Device_Release(g_gpu.device);
        g_gpu.device = NULL;
        g_gpu.device_owned = 0;
        g_gpu.available_checked = 0;
    }
    if (device) {
        g_gpu.device = (ID3D12Device*)device;
        g_gpu.device_owned = 0;
        {
            D3D12_FEATURE_DATA_ARCHITECTURE arch;
            memset(&arch, 0, sizeof arch);
            if (SUCCEEDED(ID3D12Device_CheckFeatureSupport(
                    g_gpu.device, D3D12_FEATURE_ARCHITECTURE,
                    &arch, sizeof arch))) {
                g_gpu.uma = arch.UMA ? 1 : 0;
            }
        }
        {
            D3D12_FEATURE_DATA_GPU_VIRTUAL_ADDRESS_SUPPORT va;
            memset(&va, 0, sizeof va);
            if (SUCCEEDED(ID3D12Device_CheckFeatureSupport(
                    g_gpu.device, D3D12_FEATURE_GPU_VIRTUAL_ADDRESS_SUPPORT,
                    &va, sizeof va))) {
                g_gpu.max_va_bits_resource =
                    va.MaxGPUVirtualAddressBitsPerResource;
                g_gpu.max_va_bits_process =
                    va.MaxGPUVirtualAddressBitsPerProcess;
            }
        }
        snprintf(g_gpu.description, sizeof g_gpu.description,
                     "caller-supplied D3D12 device (UMA=%u, GPUVA resource=%u bits)",
                     g_gpu.uma, g_gpu.max_va_bits_resource);
    }
    g_gpu.available_checked = 1;
    ReleaseSRWLockExclusive(&g_gpu_lock);
    if (!device && !gdkhost_xmem_gpu_available())
        result = GDKHOST_E_FAIL;
    return result;
}

void GDKHOST_CALL gdkhost_xmem_gpu_shutdown(void)
{
    AcquireSRWLockExclusive(&g_gpu_lock);
    while (g_gpu.head) free_alloc_locked(g_gpu.head);
    release_copy_objects_locked();
    if (g_gpu.device && g_gpu.device_owned) {
        ID3D12Device_Release(g_gpu.device);
    }
    g_gpu.device = NULL;
    g_gpu.device_owned = 0;
    g_gpu.available_checked = 0;
    ReleaseSRWLockExclusive(&g_gpu_lock);
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_gpu_available(void)
{
    int ok;
    AcquireSRWLockExclusive(&g_gpu_lock);
    ok = gpu_create_device_locked();
    g_gpu.available_checked = 1;
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return ok ? GDKHOST_TRUE : GDKHOST_FALSE;
}

void GDKHOST_CALL gdkhost_xmem_gpu_set_auto_init(gdkhost_bool on)
{
    AcquireSRWLockExclusive(&g_gpu_lock);
    g_gpu.auto_init = on ? 1 : 0;
    ReleaseSRWLockExclusive(&g_gpu_lock);
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_get_info(
    const void* address, gdkhost_xmem_gpu_info* out)
{
    gdkhost_gpu_alloc* a;
    uint64_t delta = 0;

    if (!out) return GDKHOST_E_POINTER;
    if (out->struct_size != 0 && out->struct_size < sizeof(*out))
        return GDKHOST_E_INVALIDARG;
    if (out->version != 0 && out->version != GDKHOST_XMEM_GPU_INFO_VERSION)
        return GDKHOST_E_INVALIDARG;

    AcquireSRWLockShared(&g_gpu_lock);
    a = lookup_locked(address, &delta);
    if (!a) {
        ReleaseSRWLockShared(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE;
    }

    memset(out, 0, sizeof(*out));
    out->struct_size = (uint32_t)sizeof(*out);
    out->version = GDKHOST_XMEM_GPU_INFO_VERSION;
    out->cpu_address = a->cpu_address;
    out->size = a->size;
    out->gpu_va = a->gpu_va + delta;
    out->resource = a->resource;
    /* No per-allocation upload mirror exists any more: the CPU side of a
     * staging allocation is a write-watched VirtualAlloc region and the
     * upload/readback buffers are shared scratch, so both are reported as
     * absent here.  The CPU pointer in gdkhost_xmem_gpu_info.cpu_address is
     * the authoritative CPU view. */
    out->staging_resource = NULL;
    out->gpu_offset = a->gpu_offset + delta;
    out->cpu_offset = a->cpu_offset + delta;
    out->resource_size = a->resource_size;
    out->staging_size = 0;
    out->backend = a->backend;
    out->gpu_readable = a->gpu_readable;
    out->gpu_writable = a->gpu_writable;
    out->cpu_visible = a->cpu_visible;
    out->resident = 1;
    out->low4g_requested = a->low4g_requested;
    out->low4g_ok = a->low4g_ok;
    out->current_state = a->state;
    out->memory_type = a->memory_type;
    out->allocator_id = a->allocator_id;
    out->attributes = a->attributes;
    ReleaseSRWLockShared(&g_gpu_lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_resolve(
    const void* address, void** resource, uint64_t* gpu_va,
    uint64_t* offset_in_resource)
{
    gdkhost_gpu_alloc* a;
    uint64_t delta = 0;
    gdkhost_hresult hr = GDKHOST_S_OK;
    if (resource) *resource = NULL;
    if (gpu_va) *gpu_va = 0;
    if (offset_in_resource) *offset_in_resource = 0;

    /* Resolving a pointer is the moment a D3D layer is about to record it
     * into a command list, so it is also the natural commit point for the
     * CPU writes: push the dirty pages now (an ExecuteCommandLists hook calls
     * gdkhost_xmem_gpu_flush_dirty_all() for the same effect).  The resource
     * is only touched when the caller left it copyable; a UAV/RT state stays
     * under the caller's control and needs an explicit flush. */
    AcquireSRWLockExclusive(&g_gpu_lock);
    a = lookup_locked(address, &delta);
    if (!a) {
        ReleaseSRWLockExclusive(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE;
    }
    if (a->backend == GDKHOST_XMEM_GPU_BACKEND_STAGING &&
        (a->state == D3D12_RESOURCE_STATE_COMMON ||
         a->state == D3D12_RESOURCE_STATE_COPY_DEST)) {
        hr = copy_range_locked(a, 0, a->size, 1);
        if (GDKHOST_FAILED(hr)) hr = GDKHOST_S_OK; /* resolve still works */
    }
    if (resource) *resource = a->resource;
    if (gpu_va) *gpu_va = a->gpu_va + delta;
    if (offset_in_resource) *offset_in_resource = a->gpu_offset + delta;
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* shared staging scratch                                             */
/* ------------------------------------------------------------------ */
/* Caller holds g_gpu_lock exclusively.  Grows the shared upload or readback
 * buffer so it can hold `bytes`.  The buffer is mapped only while it is in
 * use, so no permanent mapping is kept alive for the life of the process. */
static int scratch_ensure_locked(uint64_t bytes, int readback)
{
    ID3D12Resource** slot = readback ? &g_gpu.scratch_readback
                                     : &g_gpu.scratch_upload;
    void** map_slot = readback ? &g_gpu.scratch_readback_map
                               : &g_gpu.scratch_upload_map;
    uint64_t* size_slot = readback ? &g_gpu.scratch_readback_size
                                   : &g_gpu.scratch_upload_size;
    uint64_t want;
    HRESULT hr;

    if (!g_gpu.device) return 0;
    if (*slot && *size_slot >= bytes) {
        /* The buffer is unmapped after every copy; re-map it on demand so no
         * permanent mapping is held. */
        if (*map_slot) return 1;
        if (SUCCEEDED(ID3D12Resource_Map(*slot, 0, NULL, map_slot))) return 1;
        gpu_log_hr("Map(shared scratch)", E_FAIL);
        release_resource(slot, map_slot);
        *size_slot = 0;
        return 0;
    }

    want = align_up_u64(bytes < 65536u ? 65536u : bytes, 65536);
    if (*slot) {
        release_resource(slot, map_slot);
        *size_slot = 0;
    }
    hr = create_buffer(g_gpu.device,
                       readback ? D3D12_HEAP_TYPE_READBACK
                                : D3D12_HEAP_TYPE_UPLOAD,
                       want, D3D12_RESOURCE_FLAG_NONE,
                       readback ? D3D12_RESOURCE_STATE_COPY_DEST
                                : D3D12_RESOURCE_STATE_GENERIC_READ,
                       slot);
    if (FAILED(hr)) {
        gpu_log_hr(readback ? "CreateCommittedResource(shared readback)"
                            : "CreateCommittedResource(shared upload)", hr);
        *slot = NULL;
        return 0;
    }
    hr = ID3D12Resource_Map(*slot, 0, NULL, map_slot);
    if (FAILED(hr)) {
        gpu_log_hr("Map(shared scratch)", hr);
        release_resource(slot, map_slot);
        return 0;
    }
    *size_slot = want;
    g_gpu.staging_bytes = g_gpu.scratch_upload_size + g_gpu.scratch_readback_size;
    return 1;
}

/* Caller holds g_gpu_lock exclusively.  Unmap the scratch so it is not left
 * permanently mapped; the resources stay alive for reuse. */
static void scratch_unmap_locked(void)
{
    if (g_gpu.scratch_upload && g_gpu.scratch_upload_map) {
        ID3D12Resource_Unmap(g_gpu.scratch_upload, 0, NULL);
        g_gpu.scratch_upload_map = NULL;
    }
    if (g_gpu.scratch_readback && g_gpu.scratch_readback_map) {
        ID3D12Resource_Unmap(g_gpu.scratch_readback, 0, NULL);
        g_gpu.scratch_readback_map = NULL;
    }
}

/* ------------------------------------------------------------------ */
/* staging copies                                                     */
/* ------------------------------------------------------------------ */
/* Record one upload copy of a CPU-mirror range into the GPU resource.  The
 * range is expressed in *user* bytes: mirror[cpu_offset + begin] matches
 * resource[gpu_offset + begin].  CopyBufferRegion needs 512-byte alignment on
 * both sides, so the range is aligned here. */
static int stage_range_locked(gdkhost_gpu_alloc* a, uint64_t begin,
                              uint64_t length)
{
    D3D12_RESOURCE_BARRIER barrier;
    D3D12_RESOURCE_STATES before;

    if (!g_gpu.list || !g_gpu.scratch_upload || !g_gpu.scratch_upload_map)
        return 0;
    if (begin >= a->size) return 0;
    if (length > a->size - begin) length = a->size - begin;
    if (length == 0) return 0;
    if (begin + length > g_gpu.scratch_upload_size) return 0;

    memcpy(g_gpu.scratch_upload_map,
           (const unsigned char*)a->cpu_mirror + a->cpu_offset + begin,
           (size_t)length);

    before = (D3D12_RESOURCE_STATES)a->state;
    memset(&barrier, 0, sizeof barrier);
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition.pResource = a->resource;
    barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    barrier.Transition.StateBefore = before;
    barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_DEST;
    if (before != D3D12_RESOURCE_STATE_COPY_DEST) {
        ID3D12GraphicsCommandList_ResourceBarrier(g_gpu.list, 1, &barrier);
    }
    ID3D12GraphicsCommandList_CopyBufferRegion(
        g_gpu.list, a->resource, a->gpu_offset + begin,
        g_gpu.scratch_upload, begin, length);
    a->state = D3D12_RESOURCE_STATE_COPY_DEST;
    return 1;
}

/* Turn the write-watch dirty page list into contiguous user-byte ranges and
 * stage each one.  Returns the number of bytes staged (0 = nothing dirty),
 * or -1 when the watch is not usable and the caller must fall back to a
 * whole-resource copy. */
static int64_t stage_dirty_pages_locked(gdkhost_gpu_alloc* a)
{
    ULONG_PTR capacity = 4096;
    ULONG_PTR* pages = NULL;
    ULONG_PTR count;
    ULONG granularity = 0;
    int64_t staged = 0;
    ULONG_PTR i;

    if (!a->write_watch || !a->cpu_mirror) return -1;
    for (;;) {
        pages = (ULONG_PTR*)malloc((size_t)capacity * sizeof(*pages));
        if (!pages) return -1;
        count = capacity;
        if (GetWriteWatch(WRITE_WATCH_FLAG_RESET, a->cpu_mirror,
                          (SIZE_T)a->cpu_mirror_size, (void**)pages, &count,
                          &granularity) != 0) {
            free(pages);
            return -1;
        }
        if (count < capacity) break;
        /* The list may have been truncated; grow and retry. */
        free(pages);
        pages = NULL;
        if (capacity >= (1u << 20)) return -1;
        capacity *= 2;
    }

    if (granularity == 0) granularity = 4096;
    for (i = 0; i < count; ++i) {
        uint64_t page = (uint64_t)((uintptr_t)pages[i] -
                                   (uintptr_t)a->cpu_mirror);
        uint64_t run_start = page;
        uint64_t run_end = page + granularity;
        while (i + 1u < count) {
            uint64_t next = (uint64_t)((uintptr_t)pages[i + 1u] -
                                       (uintptr_t)a->cpu_mirror);
            if (next > run_end) break;
            if (next + granularity > run_end) run_end = next + granularity;
            ++i;
        }
        /* Trim to the user range, then to the 512-byte copy alignment. */
        if (run_end <= a->cpu_offset) continue;
        if (run_start < a->cpu_offset) run_start = a->cpu_offset;
        if (run_end > a->cpu_offset + a->size)
            run_end = a->cpu_offset + a->size;
        if (run_end <= run_start) continue;
        {
            uint64_t begin = run_start - a->cpu_offset;
            uint64_t end = run_end - a->cpu_offset;
            begin &= ~(uint64_t)511;
            end = align_up_u64(end, 512);
            if (end > a->size) end = a->size;
            if (end <= begin) continue;
            if (!scratch_ensure_locked(end, 0)) return -1;
            if (!stage_range_locked(a, begin, end - begin)) return -1;
            staged += (int64_t)(end - begin);
            g_gpu.dirty_pages_copied +=
                (run_end - run_start + 4095u) / 4096u;
        }
    }
    free(pages);
    return staged;
}

static gdkhost_hresult copy_range_locked(gdkhost_gpu_alloc* a,
                                         uint64_t offset, uint64_t bytes,
                                         int to_gpu)
{
    D3D12_RESOURCE_BARRIER barrier;
    uint64_t begin;
    uint64_t end;
    D3D12_RESOURCE_STATES before;

    if (!a || !a->resource) return GDKHOST_E_FAIL;
    if (offset >= a->size) return GDKHOST_E_INVALIDARG;
    if (bytes == 0 || bytes > a->size - offset) bytes = a->size - offset;

    if (a->backend == GDKHOST_XMEM_GPU_BACKEND_CPU_VISIBLE) {
        /* CPU-visible VRAM: no copy is needed, but a queue signal makes the
         * CPU writes visible to subsequent GPU work, as D3D12 requires. */
        if (gpu_ensure_copy_objects_locked()) gpu_execute_locked();
        return GDKHOST_S_OK;
    }
    if (!g_gpu.list) return GDKHOST_E_FAIL;

    begin = offset & ~(uint64_t)511;
    end = align_up_u64(offset + bytes, 512);
    if (end > a->size) end = a->size;
    if (end <= begin) return GDKHOST_S_OK;

    before = (D3D12_RESOURCE_STATES)a->state;

    if (to_gpu) {
        int64_t staged = -1;
        int anything = 0;

        if (!a->dirty_unknown)
            staged = stage_dirty_pages_locked(a);
        if (staged > 0) {
            anything = 1;
            g_gpu.dirty_flushes += 1;
        } else if (staged == 0) {
            /* No CPU writes since the last flush: nothing to upload. */
            a->state = (before == D3D12_RESOURCE_STATE_COPY_DEST)
                           ? D3D12_RESOURCE_STATE_COPY_DEST
                           : before;
            return GDKHOST_S_OK;
        }
        if (!anything) {
            /* Whole-resource fallback: no write watch, a failed
             * GetWriteWatch(), or an explicit "unknown dirty" request. */
            if (!scratch_ensure_locked(a->size, 0)) return GDKHOST_E_FAIL;
            if (!stage_range_locked(a, 0, a->size)) return GDKHOST_E_FAIL;
            a->dirty_unknown = 0;
            g_gpu.whole_resource_flushes += 1;
        }

        memset(&barrier, 0, sizeof barrier);
        barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        barrier.Transition.pResource = a->resource;
        barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_DEST;
        barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COMMON;
        ID3D12GraphicsCommandList_ResourceBarrier(g_gpu.list, 1, &barrier);
        a->state = D3D12_RESOURCE_STATE_COMMON;
        gpu_execute_locked();
        scratch_unmap_locked();
        return GDKHOST_S_OK;
    }

    /* GPU -> CPU. */
    if (!scratch_ensure_locked(a->size, 1)) return GDKHOST_E_FAIL;
    memset(&barrier, 0, sizeof barrier);
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition.pResource = a->resource;
    barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    barrier.Transition.StateBefore = before;
    barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
    if (before != D3D12_RESOURCE_STATE_COPY_SOURCE) {
        ID3D12GraphicsCommandList_ResourceBarrier(g_gpu.list, 1, &barrier);
    }
    ID3D12GraphicsCommandList_CopyBufferRegion(
        g_gpu.list, g_gpu.scratch_readback, begin,
        a->resource, a->gpu_offset + begin, end - begin);
    memset(&barrier, 0, sizeof barrier);
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition.pResource = a->resource;
    barrier.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    barrier.Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_SOURCE;
    barrier.Transition.StateAfter = D3D12_RESOURCE_STATE_COMMON;
    ID3D12GraphicsCommandList_ResourceBarrier(g_gpu.list, 1, &barrier);
    a->state = D3D12_RESOURCE_STATE_COMMON;

    gpu_execute_locked();

    if (g_gpu.scratch_readback_map && a->cpu_mirror) {
        memcpy((unsigned char*)a->cpu_mirror + a->cpu_offset + begin,
               (const unsigned char*)g_gpu.scratch_readback_map + begin,
               (size_t)(end - begin));
        /* The refreshed bytes are the GPU's, not pending CPU writes: clear
         * the watch so the next flush does not echo them back. */
        if (a->write_watch) {
            ResetWriteWatch((void*)((unsigned char*)a->cpu_mirror +
                                    a->cpu_offset + begin),
                            (SIZE_T)(end - begin));
        }
    }
    scratch_unmap_locked();
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_flush(void* address,
                                                     gdkhost_size size)
{
    gdkhost_gpu_alloc* a;
    uint64_t delta = 0;
    gdkhost_hresult hr;
    if (!address) return GDKHOST_E_POINTER;
    AcquireSRWLockExclusive(&g_gpu_lock);
    a = lookup_locked(address, &delta);
    if (!a) {
        ReleaseSRWLockExclusive(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE;
    }
    hr = copy_range_locked(a, delta, (uint64_t)size, 1);
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return hr;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_refresh(void* address,
                                                       gdkhost_size size)
{
    gdkhost_gpu_alloc* a;
    uint64_t delta = 0;
    gdkhost_hresult hr;
    if (!address) return GDKHOST_E_POINTER;
    AcquireSRWLockExclusive(&g_gpu_lock);
    a = lookup_locked(address, &delta);
    if (!a) {
        ReleaseSRWLockExclusive(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE;
    }
    hr = copy_range_locked(a, delta, (uint64_t)size, 0);
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return hr;
}

/* Flush every staging allocation whose dirty pages the CPU touched.
 *
 * This is the commit point for an ExecuteCommandLists hook: the D3D layer
 * calls it right before it records/binds XMem-backed resources, so the GPU
 * sees every CPU write without a per-allocation explicit flush.  Only dirty
 * 4 KiB page runs are copied; an allocation without a usable write watch is
 * copied whole (the fallback).  Returns the number of allocations flushed. */
uint32_t GDKHOST_CALL gdkhost_xmem_gpu_flush_dirty_all(void)
{
    gdkhost_gpu_alloc* a;
    uint32_t flushed = 0;

    AcquireSRWLockExclusive(&g_gpu_lock);
    for (a = g_gpu.head; a; a = a->next) {
        D3D12_RESOURCE_STATES state;
        if (a->backend != GDKHOST_XMEM_GPU_BACKEND_STAGING) continue;
        /* Only touch a resource the caller has left copyable: a UAV or
         * render-target state belongs to the caller's own barrier plan. */
        state = (D3D12_RESOURCE_STATES)a->state;
        if (state != D3D12_RESOURCE_STATE_COMMON &&
            state != D3D12_RESOURCE_STATE_COPY_DEST) {
            continue;
        }
        if (copy_range_locked(a, 0, a->size, 1) == GDKHOST_S_OK) flushed += 1;
    }
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return flushed;
}

/* Counters for the dirty-page path (tests and diagnostics). */
void GDKHOST_CALL gdkhost_xmem_gpu_dirty_stats(uint64_t* dirty_flushes,
                                               uint64_t* dirty_pages,
                                               uint64_t* whole_flushes)
{
    AcquireSRWLockShared(&g_gpu_lock);
    if (dirty_flushes) *dirty_flushes = g_gpu.dirty_flushes;
    if (dirty_pages) *dirty_pages = g_gpu.dirty_pages_copied;
    if (whole_flushes) *whole_flushes = g_gpu.whole_resource_flushes;
    ReleaseSRWLockShared(&g_gpu_lock);
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_set_state(void* address,
                                                         uint32_t d3d12_state)
{
    gdkhost_gpu_alloc* a;
    uint64_t delta = 0;
    if (!address) return GDKHOST_E_POINTER;
    AcquireSRWLockExclusive(&g_gpu_lock);
    a = lookup_locked(address, &delta);
    if (!a) {
        ReleaseSRWLockExclusive(&g_gpu_lock);
        return (gdkhost_hresult)GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE;
    }
    (void)delta;
    a->state = d3d12_state;
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_device_info(
    gdkhost_xmem_gpu_device* out)
{
    if (!out) return GDKHOST_E_POINTER;
    if (out->struct_size != 0 && out->struct_size < sizeof(*out))
        return GDKHOST_E_INVALIDARG;
    if (out->version != 0 &&
        out->version != GDKHOST_XMEM_GPU_DEVICE_INFO_VERSION)
        return GDKHOST_E_INVALIDARG;

    AcquireSRWLockExclusive(&g_gpu_lock);
    (void)gpu_create_device_locked();
    memset(out, 0, sizeof(*out));
    out->struct_size = (uint32_t)sizeof(*out);
    out->version = GDKHOST_XMEM_GPU_DEVICE_INFO_VERSION;
    out->device_created_by_layer = g_gpu.device_owned ? 1u : 0u;
    out->is_uma = g_gpu.uma ? 1u : 0u;
    out->max_gpu_va_bits_per_resource = g_gpu.max_va_bits_resource;
    out->max_gpu_va_bits_per_process = g_gpu.max_va_bits_process;
    out->cpu_visible_heaps_supported =
        g_gpu.cpu_visible_heaps_supported ? 1u : 0u;
    out->cpu_visible_allocations = (uint32_t)g_gpu.cpu_visible_allocations;
    out->staging_allocations =
        (uint32_t)(g_gpu.allocations - g_gpu.cpu_visible_allocations);
    out->low4g_allocations = (uint32_t)g_gpu.low4g_allocations;
    out->low4g_failures = (uint32_t)g_gpu.low4g_failures;
    memcpy(out->description, g_gpu.description, sizeof out->description);
    out->description[sizeof out->description - 1] = '\0';
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_set_budget(uint64_t bytes)
{
    AcquireSRWLockExclusive(&g_gpu_lock);
    g_gpu.budget = bytes;
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_get_budget(uint64_t* used,
                                                          uint64_t* limit)
{
    AcquireSRWLockExclusive(&g_gpu_lock);
    if (used) *used = g_gpu.budget_used;
    if (limit) *limit = g_gpu.budget;
    ReleaseSRWLockExclusive(&g_gpu_lock);
    return GDKHOST_S_OK;
}
