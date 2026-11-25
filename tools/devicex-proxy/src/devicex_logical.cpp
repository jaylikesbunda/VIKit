/*
 * devicex_logical.cpp -- host-side Space 0..8 binder for a `--logical-hlsl`
 * module.  See include/devicex/devicex_logical.h for the ABI this implements.
 *
 * The binder owns:
 *   - the unified root signature (spaces 0..6 unbounded image/sampler tables,
 *     space 7 bounded t2..t9 SRV / u10..u13 UAV / space-0 b0..b31 CBV, the
 *     sampler table, and the appended SRV/UAV/CBV ranges of spaces 8..18 the
 *     translator's ABI declares -- see the parameter table in
 *     include/devicex/devicex_logical.h);
 *   - the four space-7 buffers (%va_map, %va_heap, %user_data, %desc_map);
 *   - a shader-visible CBV_SRV_UAV heap and a SAMPLER heap;
 *   - a private upload/readback queue so a host can seed and verify the tables
 *     without touching the guest's queue.
 *
 * The probe algorithms are the translator's (tools/shared rdna2spirv.py
 * va_index / desc_lookup), reproduced here so the host fills exactly the slots
 * the module reads.  Nothing is guessed: a descriptor whose base address names
 * nothing registered is refused and counted.
 *
 * Build: g++ -std=c++17 -O2 -c devicex_logical.cpp
 */
#define _WIN32_WINNT 0x0A00
#include <cstdlib>
#include <windows.h>
#include <d3d12.h>
#include <dxgi.h>

#include <cstdio>
#include <cstring>
#include <new>

#include "devicex/devicex_logical.h"

namespace {

constexpr uint32_t kFnvOffset = 2166136261u;
constexpr uint32_t kFnvPrime = 16777619u;

/* One shader-visible CBV_SRV_UAV heap slot per (class, space, register). */
struct HeapLayout {
    uint32_t srv_space_base[DEVICEX_LOGICAL_UNBOUNDED_SPACES]; /* space 0..6 */
    uint32_t srv_space_reg[DEVICEX_LOGICAL_UNBOUNDED_SPACES];  /* base register */
    uint32_t srv7_base;   /* t2..t9 */
    uint32_t uav7_base;   /* u10..u13 */
    uint32_t cbv0_base;   /* b0..b31 */
    uint32_t total;
    uint32_t sampler_total;
};

/* Regions appended for the ranges indices 12..57 add.  They start at the end of
 * the original 512-slot heap, so every slot published before this change keeps
 * its index. */
constexpr uint32_t kExtraBase = 512u;
constexpr uint32_t kUavSpaceBase = kExtraBase;                              /* 6 x 32 */
constexpr uint32_t kUavHiBase = kUavSpaceBase + 6u * DEVICEX_LOGICAL_SPACE_REGISTERS;
constexpr uint32_t kSrvHiBase = kUavHiBase + 11u * DEVICEX_LOGICAL_SPACE_REGISTERS;
constexpr uint32_t kCbvSpaceBase = kSrvHiBase + 11u * DEVICEX_LOGICAL_SPACE_REGISTERS;
constexpr uint32_t kExtraTotal = kCbvSpaceBase + 18u * DEVICEX_LOGICAL_SPACE_REGISTERS;

constexpr HeapLayout kLayout = {
    /* srv_space_base */ {0u, 64u, 128u, 192u, 256u, 320u, 0u},
    /* srv_space_reg  */ {0u, 3u, 5u, 6u, 4u, 7u, 0u},
    /* srv7_base */ 448u,
    /* uav7_base */ 456u,
    /* cbv0_base */ 460u,
    /* total     */ kExtraTotal,
    /* sampler_total */ 2u * DEVICEX_LOGICAL_SPACE_CAPACITY,
};

/* Second half of the SAMPLER heap: the space-8 comparison bank shadows the
 * space-0 samplers at the same index. */
constexpr uint32_t kComparisonSamplerBase = DEVICEX_LOGICAL_SPACE_CAPACITY;

/* Space 6 is the storage-view (UAV) array; the other spaces 0..5 are SRVs. */
constexpr uint32_t kSpace6IsUav = 1u;
constexpr uint32_t kSpace6UavBase = 384u;
constexpr uint32_t kSpace6UavReg = 8u;

inline uint32_t round_up(uint32_t value, uint32_t align) {
    return (value + align - 1u) & ~(align - 1u);
}

inline uint32_t floor_pow2(uint32_t value) {
    uint32_t p = 1u;
    while (p * 2u <= value && p < (1u << 31)) p *= 2u;
    return p;
}

inline uint64_t align_up64(uint64_t value, uint64_t align) {
    return (value + align - 1ull) & ~(align - 1ull);
}

} // namespace

struct devicex_logical_binder {
    ID3D12Device* device = nullptr;
    ID3D12RootSignature* root = nullptr;
    ID3DBlob* root_blob = nullptr;   /* serialized once; the stream path reuses it */

    /* space 7 buffers */
    ID3D12Resource* va_map = nullptr;
    ID3D12Resource* va_heap = nullptr;
    ID3D12Resource* user = nullptr;
    ID3D12Resource* desc_map = nullptr;
    uint64_t va_map_bytes = 0;
    uint64_t va_heap_bytes = 0;
    uint64_t user_bytes = 0;
    uint64_t desc_map_bytes = 0;
    uint32_t va_map_entries = 0;
    uint32_t desc_map_entries = 0;

    /* CPU mirrors + staging */
    void* va_map_cpu = nullptr;
    void* desc_map_cpu = nullptr;
    void* user_cpu = nullptr;
    void* va_heap_cpu = nullptr;
    ID3D12Resource* va_heap_staging = nullptr;
    void* va_heap_staging_cpu = nullptr;
    ID3D12Resource* va_heap_readback = nullptr;
    void* va_heap_readback_cpu = nullptr;
    ID3D12Resource* upload_staging = nullptr;
    void* upload_staging_cpu = nullptr;
    uint64_t upload_staging_bytes = 0;

    /* descriptors */
    ID3D12DescriptorHeap* srv_heap = nullptr;
    D3D12_CPU_DESCRIPTOR_HANDLE srv_cpu = {};
    D3D12_GPU_DESCRIPTOR_HANDLE srv_gpu = {};
    uint32_t srv_inc = 0;
    ID3D12DescriptorHeap* sampler_heap = nullptr;
    D3D12_CPU_DESCRIPTOR_HANDLE sampler_cpu = {};
    D3D12_GPU_DESCRIPTOR_HANDLE sampler_gpu = {};
    uint32_t sampler_inc = 0;
    uint32_t sampler_used = 0;

    /* private queue for uploads/readbacks */
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12Fence* fence = nullptr;
    uint64_t fence_value = 0;
    HANDLE fence_event = nullptr;

    /* tracked states */
    D3D12_RESOURCE_STATES va_map_state = D3D12_RESOURCE_STATE_COMMON;
    D3D12_RESOURCE_STATES desc_map_state = D3D12_RESOURCE_STATE_COMMON;
    D3D12_RESOURCE_STATES va_heap_state = D3D12_RESOURCE_STATE_COMMON;
    D3D12_RESOURCE_STATES user_state = D3D12_RESOURCE_STATE_COMMON;

    /* %va_map bookkeeping */
    uint32_t pages_used = 0;
    uint32_t pages_capacity = 0;
    /* Shared %va_heap pool.  When heap_pooled is set this binder leases 4 MiB
     * pages from the process-wide pool instead of owning an 8 MiB resource;
     * pool_guest[] records the leases to return on va_clear/destroy. */
    int heap_pooled = 0;
    uint32_t pool_guest[8] = {};
    uint32_t pool_guest_n = 0;
    uint64_t* va_map_warned = nullptr;   /* one bit per bucket: warn once */
    uint32_t va_map_warned_words = 0;
    uint32_t va_heap_full_warned = 0;
    /* dirty tracking: only changed %va_map entries and written %va_heap bytes
     * are uploaded (a full 4 MiB + 8 MiB upload per draw capped the FPS). */
    uint32_t va_live[64];          /* slots currently set in the CPU mirror */
    uint32_t va_live_n = 0;
    bool va_live_overflow = false;
    uint32_t va_dirty[160];        /* slots changed since the last upload */
    uint32_t va_dirty_n = 0;
    bool va_dirty_all = true;      /* first commit uploads everything */
    struct heap_range { uint64_t off, len; };
    heap_range heap_ranges[8];
    uint32_t heap_range_n = 0;
    bool heap_marked = false;
    bool heap_unknown = true;      /* written without marks: treat as full */

    /* %desc_map bookkeeping */
    uint32_t desc_used = 0;
    bool desc_dirty = true;

    /* unbounded table bookkeeping: which (space, register) slots are live */
    uint32_t srv_slot_used[DEVICEX_LOGICAL_SPACE_CAPACITY];
    uint32_t sampler_slot_used[2u * DEVICEX_LOGICAL_SPACE_CAPACITY];
    uint32_t live_space[DEVICEX_LOGICAL_UNBOUNDED_SPACES];

    /* optional warning sink (see devicex_logical_set_warn_sink) */
    devicex_logical_warn_fn warn_fn = nullptr;
    void* warn_user = nullptr;

    devicex_logical_stats stats{};
};

namespace {

/* ------------------------------------------------------------------ helpers */

/* True when `device` is WARP (the Microsoft Basic Render Driver) or another
 * UMA adapter with no dedicated VRAM: the %va_heap window stays small there so
 * the binder does not hold a quarter of a gigabyte of shared memory.
 *
 * A WARP D3D12 device does not expose IDXGIDevice (QueryInterface returns
 * E_NOINTERFACE, measured), so the adapter description cannot be read that way.
 * The DXGI path is kept for a hardware adapter whose vendor is Microsoft, and
 * the D3D12 architecture feature (UMA && CacheCoherentUMA, TRUE on WARP and
 * FALSE on a discrete GPU) is the fallback that actually identifies WARP here. */
static const GUID kIdxgiDeviceIID =
    {0x54ec77fa, 0x1377, 0x44e6, {0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c}};

/* The adapter description behind `device`, when DXGI can name one. */
bool dxgi_adapter_desc(ID3D12Device* device, DXGI_ADAPTER_DESC* out) {
    IDXGIDevice* dxgi = nullptr;
    IDXGIAdapter* adapter = nullptr;
    bool ok = false;
    if (!device || !out) return false;
    if (SUCCEEDED(device->QueryInterface(kIdxgiDeviceIID, (void**)&dxgi)) && dxgi) {
        if (SUCCEEDED(dxgi->GetAdapter(&adapter)) && adapter) {
            ok = SUCCEEDED(adapter->GetDesc(out));
            adapter->Release();
        }
        dxgi->Release();
    }
    return ok;
}

bool is_warp_device(ID3D12Device* device) {
    DXGI_ADAPTER_DESC desc = {};
    if (!device) return false;
    if (dxgi_adapter_desc(device, &desc) && desc.VendorId == 0x1414u && desc.DeviceId == 0x008Cu)
        return true;
    {
        D3D12_FEATURE_DATA_ARCHITECTURE arch = {};
        arch.NodeIndex = 0;
        if (SUCCEEDED(device->CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE, &arch,
                                                  sizeof(arch))) &&
            arch.UMA && arch.CacheCoherentUMA)
            return true;
    }
    return false;
}

/* The %va_heap window for `device`.  256 MiB on a discrete GPU, but never more
 * than an eighth of dedicated VRAM, and 16 MiB on WARP or another UMA adapter,
 * which has no dedicated VRAM to spend.  Rounded down to whole 4 MiB pages so
 * pages_capacity is exact. */
uint32_t va_heap_default_bytes(ID3D12Device* device) {
    DXGI_ADAPTER_DESC desc = {};
    uint64_t want = DEVICEX_LOGICAL_VA_HEAP_DEFAULT_BYTES;
    char small[2] = {};
    if (GetEnvironmentVariableA("DEVICEX_LOGICAL_SMALL_VA_HEAP", small, sizeof(small)) == 1 &&
        small[0] == '1')
        return DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES;
    if (is_warp_device(device)) return DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES;
    if (dxgi_adapter_desc(device, &desc) && desc.DedicatedVideoMemory) {
        const uint64_t cap = (uint64_t)desc.DedicatedVideoMemory / 8ull;
        if (cap < want) want = cap;
    }
    if (want < DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES) want = DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES;
    return (uint32_t)(want & ~(DEVICEX_LOGICAL_PAGE_BYTES - 1ull));
}

ID3D12Resource* make_buffer(ID3D12Device* device, uint64_t bytes,
                            D3D12_HEAP_TYPE heap, D3D12_RESOURCE_STATES state,
                            D3D12_RESOURCE_FLAGS flags) {
    D3D12_HEAP_PROPERTIES props = {};
    props.Type = heap;
    props.CPUPageProperty = D3D12_CPU_PAGE_PROPERTY_UNKNOWN;
    props.MemoryPoolPreference = D3D12_MEMORY_POOL_UNKNOWN;
    props.CreationNodeMask = 1;
    props.VisibleNodeMask = 1;
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Alignment = 0;
    desc.Width = bytes;
    desc.Height = 1;
    desc.DepthOrArraySize = 1;
    desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_UNKNOWN;
    desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    desc.Flags = flags;
    ID3D12Resource* out = nullptr;
    HRESULT hr = device->CreateCommittedResource(
        &props, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr,
        __uuidof(ID3D12Resource), (void**)&out);
    if (FAILED(hr)) {
        std::fprintf(stderr, "[logical] CreateCommittedResource(%llu bytes, heap %u) HRESULT=0x%08lx\n",
                     (unsigned long long)desc.Width, (unsigned)props.Type, (unsigned long)hr);
        return nullptr;
    }
    return out;
}

bool map_range(ID3D12Resource* resource, void** cpu) {
    D3D12_RANGE range = {0, 0};
    return SUCCEEDED(resource->Map(0, &range, cpu));
}

/* The sampler heap is static in layout and only needed once an S# is published.
 * Creating one per binder at create time hit the device's sampler-descriptor
 * budget at the 2,048-slot stress (2048 x 128 samplers), so allocate it on
 * first use.  A binder that never samples never creates a sampler heap. */
bool ensure_sampler_heap(devicex_logical_binder* b) {
    if (b->sampler_heap) return true;
    D3D12_DESCRIPTOR_HEAP_DESC hd = {};
    hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
    hd.NumDescriptors = kLayout.sampler_total;
    hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    if (FAILED(b->device->CreateDescriptorHeap(&hd, __uuidof(ID3D12DescriptorHeap),
                                               (void**)&b->sampler_heap)))
        return false;
    b->sampler_cpu = b->sampler_heap->GetCPUDescriptorHandleForHeapStart();
    b->sampler_gpu = b->sampler_heap->GetGPUDescriptorHandleForHeapStart();
    b->sampler_inc = b->device->GetDescriptorHandleIncrementSize(
        D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER);
    return true;
}

/* One shared default SAMPLER heap per device so binders without custom S#
 * publications still bind valid linear-clamp + comparison sampler tables
 * without consuming a per-binder sampler heap (keeps 2,048-binder cap safe). */
struct default_sampler_state {
    SRWLOCK lock;
    ID3D12Device* device;
    ID3D12DescriptorHeap* heap;
    D3D12_GPU_DESCRIPTOR_HANDLE gpu;
    uint32_t inc;
};
default_sampler_state g_default_samplers = {};

bool ensure_default_samplers(ID3D12Device* device, ID3D12DescriptorHeap** out_heap,
                             D3D12_GPU_DESCRIPTOR_HANDLE* out_gpu, uint32_t* out_inc) {
    if (!device) return false;
    AcquireSRWLockExclusive(&g_default_samplers.lock);
    if (g_default_samplers.device != device || !g_default_samplers.heap) {
        if (g_default_samplers.heap) {
            g_default_samplers.heap->Release();
            g_default_samplers.heap = nullptr;
        }
        g_default_samplers.device = nullptr;
        D3D12_DESCRIPTOR_HEAP_DESC hd = {};
        hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
        hd.NumDescriptors = kLayout.sampler_total;
        hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
        ID3D12DescriptorHeap* heap = nullptr;
        if (SUCCEEDED(device->CreateDescriptorHeap(&hd, __uuidof(ID3D12DescriptorHeap),
                                                   (void**)&heap)) && heap) {
            D3D12_CPU_DESCRIPTOR_HANDLE cpu = heap->GetCPUDescriptorHandleForHeapStart();
            uint32_t inc = device->GetDescriptorHandleIncrementSize(
                D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER);
            D3D12_SAMPLER_DESC sd = {};
            sd.Filter = D3D12_FILTER_MIN_MAG_MIP_LINEAR;
            sd.AddressU = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
            sd.AddressV = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
            sd.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
            sd.MaxAnisotropy = 1;
            sd.ComparisonFunc = D3D12_COMPARISON_FUNC_NEVER;
            sd.MaxLOD = 3.402823466e+38f;
            for (uint32_t i = 0; i < DEVICEX_LOGICAL_SPACE_CAPACITY; i++) {
                D3D12_CPU_DESCRIPTOR_HANDLE h = cpu;
                h.ptr += (SIZE_T)i * inc;
                device->CreateSampler(&sd, h);
            }
            sd.Filter = D3D12_FILTER_COMPARISON_MIN_MAG_MIP_LINEAR;
            sd.ComparisonFunc = D3D12_COMPARISON_FUNC_LESS_EQUAL;
            for (uint32_t i = 0; i < DEVICEX_LOGICAL_SPACE_CAPACITY; i++) {
                D3D12_CPU_DESCRIPTOR_HANDLE h = cpu;
                h.ptr += (SIZE_T)(kComparisonSamplerBase + i) * inc;
                device->CreateSampler(&sd, h);
            }
            g_default_samplers.device = device;
            g_default_samplers.heap = heap;
            g_default_samplers.gpu = heap->GetGPUDescriptorHandleForHeapStart();
            g_default_samplers.inc = inc;
        }
    }
    bool ok = (g_default_samplers.heap != nullptr);
    if (ok) {
        *out_heap = g_default_samplers.heap;
        *out_gpu = g_default_samplers.gpu;
        *out_inc = g_default_samplers.inc;
    }
    ReleaseSRWLockExclusive(&g_default_samplers.lock);
    return ok;
}

/* ---- shared %va_heap pool ------------------------------------------------
 *
 * Every per-draw snapshot binder used to own an 8 MiB %va_heap resource and an
 * 8 MiB CPU mirror.  At the 128-slot cap that is already ~1 GiB + ~1 GiB; at
 * the 2000-draw target it would be ~16 GiB + ~16 GiB.  The %va_map ABI already
 * addresses 4 MiB pages by an arbitrary dword base, so all binders can share
 * one pool resource and lease pages from it.  Leases are refcounted by guest
 * page, so repeated draws over the same world texture page reuse one slot.
 * A pool lease records the guest page so va_clear/destroy can return it.
 *
 * The pool is opt-in for the snapshot binder size (2 × 4 MiB) and can be
 * disabled with DEVICEX_LOGICAL_NO_POOL=1; every other binder keeps its own
 * resource, so the existing size/ABI tests are unchanged.
 */
namespace {
constexpr uint32_t kPoolMaxPages = 512u;

struct heap_lease {
    uint32_t guest_page;
    uint32_t refs;
    int32_t slot;
};

struct heap_pool_state {
    SRWLOCK lock;
    ID3D12Device* device;
    ID3D12Resource* resource;
    unsigned char* cpu;
    uint64_t bytes;
    uint32_t pages;
    uint32_t refs;
    uint64_t used[kPoolMaxPages / 64u];
    heap_lease leases[kPoolMaxPages];
    uint32_t lease_n;
};
heap_pool_state g_heap_pool = {};

uint64_t pool_want_bytes() {
    uint64_t mb = 1024u;   /* 256 pages; DEVICEX_LOGICAL_POOL_MB overrides */
    const char* env = getenv("DEVICEX_LOGICAL_POOL_MB");
    if (env && env[0]) {
        long v = strtol(env, nullptr, 10);
        if (v >= 64 && v <= 8192) mb = (uint64_t)v;
    }
    uint64_t bytes = mb << 20;
    uint64_t cap = (uint64_t)kPoolMaxPages * DEVICEX_LOGICAL_PAGE_BYTES;
    if (bytes > cap) bytes = cap;
    return bytes & ~(DEVICEX_LOGICAL_PAGE_BYTES - 1ull);
}

bool pool_acquire(ID3D12Device* device, uint64_t* out_bytes) {
    if (!device || !out_bytes) return false;
    AcquireSRWLockExclusive(&g_heap_pool.lock);
    if (g_heap_pool.device != device || !g_heap_pool.resource) {
        if (g_heap_pool.resource) {
            g_heap_pool.resource->Release();
            g_heap_pool.resource = nullptr;
        }
        if (g_heap_pool.cpu) {
            free(g_heap_pool.cpu);
            g_heap_pool.cpu = nullptr;
        }
        if (g_heap_pool.device) {
            g_heap_pool.device->Release();
            g_heap_pool.device = nullptr;
        }
        std::memset(g_heap_pool.used, 0, sizeof(g_heap_pool.used));
        std::memset(g_heap_pool.leases, 0, sizeof(g_heap_pool.leases));
        g_heap_pool.lease_n = 0;
        uint64_t bytes = pool_want_bytes();
        ID3D12Resource* res =
            make_buffer(device, bytes, D3D12_HEAP_TYPE_DEFAULT,
                        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        unsigned char* cpu = (unsigned char*)calloc(1, (size_t)bytes);
        if (!res || !cpu) {
            if (res) res->Release();
            free(cpu);
            ReleaseSRWLockExclusive(&g_heap_pool.lock);
            return false;
        }
        device->AddRef();
        g_heap_pool.device = device;
        g_heap_pool.resource = res;
        g_heap_pool.cpu = cpu;
        g_heap_pool.bytes = bytes;
        g_heap_pool.pages = (uint32_t)(bytes / DEVICEX_LOGICAL_PAGE_BYTES);
    }
    g_heap_pool.refs++;
    *out_bytes = g_heap_pool.bytes;
    ReleaseSRWLockExclusive(&g_heap_pool.lock);
    return true;
}

void pool_release() {
    AcquireSRWLockExclusive(&g_heap_pool.lock);
    if (g_heap_pool.refs) g_heap_pool.refs--;
    if (g_heap_pool.refs == 0 && g_heap_pool.resource) {
        g_heap_pool.resource->Release();
        g_heap_pool.resource = nullptr;
        free(g_heap_pool.cpu);
        g_heap_pool.cpu = nullptr;
        g_heap_pool.device->Release();
        g_heap_pool.device = nullptr;
        g_heap_pool.bytes = 0;
        g_heap_pool.pages = 0;
        std::memset(g_heap_pool.used, 0, sizeof(g_heap_pool.used));
        std::memset(g_heap_pool.leases, 0, sizeof(g_heap_pool.leases));
        g_heap_pool.lease_n = 0;
    }
    ReleaseSRWLockExclusive(&g_heap_pool.lock);
}

/* Lease the pool slot holding `guest_page`, or a fresh zeroed slot.  Returns
 * -1 when the pool is full. */
int32_t pool_lease(uint32_t guest_page) {
    int32_t slot = -1;
    AcquireSRWLockExclusive(&g_heap_pool.lock);
    for (uint32_t i = 0; i < g_heap_pool.lease_n; i++) {
        if (g_heap_pool.leases[i].guest_page == guest_page) {
            g_heap_pool.leases[i].refs++;
            slot = g_heap_pool.leases[i].slot;
            ReleaseSRWLockExclusive(&g_heap_pool.lock);
            return slot;
        }
    }
    for (uint32_t p = 0; p < g_heap_pool.pages; p++) {
        uint64_t bit = 1ull << (p & 63u);
        if ((g_heap_pool.used[p >> 6] & bit) == 0u) {
            g_heap_pool.used[p >> 6] |= bit;
            std::memset(g_heap_pool.cpu + (uint64_t)p * DEVICEX_LOGICAL_PAGE_BYTES, 0,
                        (size_t)DEVICEX_LOGICAL_PAGE_BYTES);
            if (g_heap_pool.lease_n < kPoolMaxPages) {
                g_heap_pool.leases[g_heap_pool.lease_n].guest_page = guest_page;
                g_heap_pool.leases[g_heap_pool.lease_n].refs = 1;
                g_heap_pool.leases[g_heap_pool.lease_n].slot = (int32_t)p;
                g_heap_pool.lease_n++;
            }
            slot = (int32_t)p;
            break;
        }
    }
    ReleaseSRWLockExclusive(&g_heap_pool.lock);
    return slot;
}

void pool_unlease(uint32_t guest_page) {
    AcquireSRWLockExclusive(&g_heap_pool.lock);
    for (uint32_t i = 0; i < g_heap_pool.lease_n; i++) {
        if (g_heap_pool.leases[i].guest_page == guest_page) {
            if (g_heap_pool.leases[i].refs > 1u) {
                g_heap_pool.leases[i].refs--;
            } else {
                uint32_t p = (uint32_t)g_heap_pool.leases[i].slot;
                if (p < kPoolMaxPages)
                    g_heap_pool.used[p >> 6] &= ~(1ull << (p & 63u));
                g_heap_pool.leases[i] = g_heap_pool.leases[--g_heap_pool.lease_n];
                g_heap_pool.leases[g_heap_pool.lease_n] = {};
            }
            break;
        }
    }
    ReleaseSRWLockExclusive(&g_heap_pool.lock);
}
} // namespace
/* One private upload queue shared by every binder.  A queue per snapshot
 * binder exhausted the driver's command-queue budget: binder creation then
 * failed and whole frames of draws were dropped (black frames). */
struct shared_upload_queue {
    ID3D12CommandQueue* queue = nullptr;
    ID3D12CommandAllocator* allocator = nullptr;
    ID3D12GraphicsCommandList* list = nullptr;
    ID3D12Fence* fence = nullptr;
    HANDLE event = nullptr;
    uint64_t value = 0;
    SRWLOCK lock = SRWLOCK_INIT;
};
shared_upload_queue g_upq;
SRWLOCK g_upq_init_lock = SRWLOCK_INIT;

bool shared_queue_get(ID3D12Device* device) {
    AcquireSRWLockExclusive(&g_upq_init_lock);
    if (!g_upq.queue) {
        D3D12_COMMAND_QUEUE_DESC qd = {};
        qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
        ID3D12CommandQueue* q = nullptr;
        ID3D12CommandAllocator* a = nullptr;
        ID3D12GraphicsCommandList* l = nullptr;
        ID3D12Fence* f = nullptr;
        if (SUCCEEDED(device->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue), (void**)&q)) &&
            SUCCEEDED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT,
                                                     __uuidof(ID3D12CommandAllocator), (void**)&a)) &&
            SUCCEEDED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, a, nullptr,
                                                __uuidof(ID3D12GraphicsCommandList), (void**)&l)) &&
            SUCCEEDED(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, __uuidof(ID3D12Fence), (void**)&f))) {
            l->Close();
            g_upq.event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
            g_upq.allocator = a; g_upq.list = l; g_upq.fence = f;
            g_upq.queue = q; /* published last */
        } else {
            if (l) l->Release();
            if (a) a->Release();
            if (f) f->Release();
            if (q) q->Release();
        }
    }
    const bool ok = g_upq.queue && g_upq.event;
    ReleaseSRWLockExclusive(&g_upq_init_lock);
    return ok;
}

/* Run one command list body on the shared private queue and wait for it. */
template <typename Body>
bool run_now(devicex_logical_binder* b, Body&& body) {
    (void)b;
    if (!g_upq.queue || !g_upq.event) return false;
    AcquireSRWLockExclusive(&g_upq.lock);
    bool ok = false;
    do {
        if (FAILED(g_upq.allocator->Reset())) break;
        if (FAILED(g_upq.list->Reset(g_upq.allocator, nullptr))) break;
        body(g_upq.list);
        if (FAILED(g_upq.list->Close())) break;
        ID3D12CommandList* lists[1] = {g_upq.list};
        g_upq.queue->ExecuteCommandLists(1, lists);
        const uint64_t value = ++g_upq.value;
        if (FAILED(g_upq.queue->Signal(g_upq.fence, value))) break;
        if (g_upq.fence->GetCompletedValue() < value) {
            if (FAILED(g_upq.fence->SetEventOnCompletion(value, g_upq.event))) break;
            if (WaitForSingleObject(g_upq.event, 30000) != WAIT_OBJECT_0) break;
        }
        ok = true;
    } while (0);
    ReleaseSRWLockExclusive(&g_upq.lock);
    return ok;
}

void barrier(ID3D12GraphicsCommandList* list, ID3D12Resource* resource,
             D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
    if (before == after) return;
    D3D12_RESOURCE_BARRIER b = {};
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Flags = D3D12_RESOURCE_BARRIER_FLAG_NONE;
    b.Transition.pResource = resource;
    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    b.Transition.StateBefore = before;
    b.Transition.StateAfter = after;
    list->ResourceBarrier(1, &b);
}

/* ------------------------------------------------------------------- views */

static UINT sanitize_component_mapping(uint32_t cm) {
    if ((cm & ~0x1FFFu) == 0u && (cm & 0x1000u) != 0u &&
        (cm & 7u) <= 5u && ((cm >> 3) & 7u) <= 5u &&
        ((cm >> 6) & 7u) <= 5u && ((cm >> 9) & 7u) <= 5u) {
        return (UINT)cm;
    }
    return D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
}

void srv_desc_for(const devicex_xdesc_tdesc* t, D3D12_SHADER_RESOURCE_VIEW_DESC* v) {
    std::memset(v, 0, sizeof(*v));
    v->Format = (DXGI_FORMAT)t->dxgi_format;
    v->Shader4ComponentMapping = sanitize_component_mapping(t->component_mapping);
    switch (t->type) {
    case 8: /* 1D */
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1D;
        v->Texture1D.MostDetailedMip = t->base_level;
        v->Texture1D.MipLevels = t->mip_levels;
        break;
    case 9: /* 2D */
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
        v->Texture2D.MostDetailedMip = t->base_level;
        v->Texture2D.MipLevels = t->mip_levels;
        if (v->Format == DXGI_FORMAT_X32_TYPELESS_G8X24_UINT ||
            v->Format == DXGI_FORMAT_X24_TYPELESS_G8_UINT) {
            v->Texture2D.PlaneSlice = 1;
        }
        break;
    case 10: /* 3D */
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURE3D;
        v->Texture3D.MostDetailedMip = t->base_level;
        v->Texture3D.MipLevels = t->mip_levels;
        break;
    case 11: /* CUBE */
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURECUBE;
        v->TextureCube.MostDetailedMip = t->base_level;
        v->TextureCube.MipLevels = t->mip_levels;
        break;
    case 12: /* 1D_ARRAY */
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURE1DARRAY;
        v->Texture1DArray.MostDetailedMip = t->base_level;
        v->Texture1DArray.MipLevels = t->mip_levels;
        v->Texture1DArray.FirstArraySlice = t->base_array;
        v->Texture1DArray.ArraySize = t->array_size;
        break;
    case 13: /* 2D_ARRAY */
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DARRAY;
        v->Texture2DArray.MostDetailedMip = t->base_level;
        v->Texture2DArray.MipLevels = t->mip_levels;
        v->Texture2DArray.FirstArraySlice = t->base_array;
        v->Texture2DArray.ArraySize = t->array_size;
        if (v->Format == DXGI_FORMAT_X32_TYPELESS_G8X24_UINT ||
            v->Format == DXGI_FORMAT_X24_TYPELESS_G8_UINT) {
            v->Texture2DArray.PlaneSlice = 1;
        }
        break;
    case 14: /* 2D_MSAA */
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DMS;
        break;
    case 15: /* 2D_ARRAY_MSAA */
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2DMSARRAY;
        v->Texture2DMSArray.FirstArraySlice = t->base_array;
        v->Texture2DMSArray.ArraySize = t->array_size;
        break;
    default:
        v->ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
        v->Texture2D.MipLevels = t->mip_levels;
        break;
    }
}

/* The storage-view twin of srv_desc_for.  A UAV has a single mip slice, so
 * base_level selects it and mip_levels is not part of the view.  Returns 0 for
 * the image types D3D12 cannot expose as a UAV (MSAA, cube): the caller refuses
 * instead of creating a view D3D12 would reject. */
int uav_desc_for(const devicex_xdesc_tdesc* t, D3D12_UNORDERED_ACCESS_VIEW_DESC* v) {
    std::memset(v, 0, sizeof(*v));
    v->Format = (DXGI_FORMAT)t->dxgi_format;
    switch (t->type) {
    case 8: /* 1D */
        v->ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1D;
        v->Texture1D.MipSlice = t->base_level;
        return 1;
    case 9: /* 2D */
        v->ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2D;
        v->Texture2D.MipSlice = t->base_level;
        v->Texture2D.PlaneSlice = 0;
        return 1;
    case 10: /* 3D */
        v->ViewDimension = D3D12_UAV_DIMENSION_TEXTURE3D;
        v->Texture3D.MipSlice = t->base_level;
        v->Texture3D.FirstWSlice = 0;
        v->Texture3D.WSize = t->depth ? t->depth : 1u;
        return 1;
    case 12: /* 1D_ARRAY */
        v->ViewDimension = D3D12_UAV_DIMENSION_TEXTURE1DARRAY;
        v->Texture1DArray.MipSlice = t->base_level;
        v->Texture1DArray.FirstArraySlice = t->base_array;
        v->Texture1DArray.ArraySize = t->array_size;
        return 1;
    case 13: /* 2D_ARRAY */
        v->ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
        v->Texture2DArray.MipSlice = t->base_level;
        v->Texture2DArray.PlaneSlice = 0;
        v->Texture2DArray.FirstArraySlice = t->base_array;
        v->Texture2DArray.ArraySize = t->array_size;
        return 1;
    default:
        /* 11 CUBE, 14 2D_MSAA, 15 2D_ARRAY_MSAA: no UAV view exists. */
        return 0;
    }
}

void sampler_desc_for(const devicex_xdesc_sdesc* s, D3D12_SAMPLER_DESC* d) {
    std::memset(d, 0, sizeof(*d));
    d->Filter = (D3D12_FILTER)s->filter;
    d->AddressU = (D3D12_TEXTURE_ADDRESS_MODE)s->address_u;
    d->AddressV = (D3D12_TEXTURE_ADDRESS_MODE)s->address_v;
    d->AddressW = (D3D12_TEXTURE_ADDRESS_MODE)s->address_w;
    d->MipLODBias = s->mip_lod_bias;
    d->MaxAnisotropy = s->max_anisotropy;
    d->ComparisonFunc = (D3D12_COMPARISON_FUNC)s->comparison_func;
    for (int i = 0; i < 4; i++) d->BorderColor[i] = s->border_color[i];
    d->MinLOD = s->min_lod;
    d->MaxLOD = s->max_lod;
}

/* Slot index in the CBV_SRV_UAV heap for an SRV (space, register). */
bool srv_slot(uint32_t space, uint32_t reg, uint32_t* out) {
    if (space < DEVICEX_LOGICAL_UNBOUNDED_SPACES) {
        if (space == 6u) {
            if (reg < kSpace6UavReg || reg >= kSpace6UavReg + DEVICEX_LOGICAL_SPACE_CAPACITY)
                return false;
            *out = kSpace6UavBase + (reg - kSpace6UavReg);
            return true;
        }
        if (reg < kLayout.srv_space_reg[space] ||
            reg >= kLayout.srv_space_reg[space] + DEVICEX_LOGICAL_SPACE_CAPACITY)
            return false;
        *out = kLayout.srv_space_base[space] + (reg - kLayout.srv_space_reg[space]);
        return true;
    }
    if (space == DEVICEX_LOGICAL_SPACE) {
        if (reg >= DEVICEX_LOGICAL_DESC_MAP_REG && reg <= DEVICEX_LOGICAL_VA_MAP_REG) {
            *out = kLayout.srv7_base + (reg - DEVICEX_LOGICAL_DESC_MAP_REG);
            return true;
        }
        return false;
    }
    if (space > DEVICEX_LOGICAL_LAST_SPACE || reg >= DEVICEX_LOGICAL_SPACE_REGISTERS)
        return false;
    *out = kSrvHiBase + (space - 8u) * DEVICEX_LOGICAL_SPACE_REGISTERS + reg;
    return true;
}

/* Slot index in the CBV_SRV_UAV heap for the space-7 UAV range u10..u13
 * (%va_heap u10, %user_data u11, two spare slots). */
bool uav7_slot(uint32_t reg, uint32_t* out) {
    if (reg < DEVICEX_LOGICAL_VA_HEAP_REG ||
        reg >= DEVICEX_LOGICAL_VA_HEAP_REG + 4u)
        return false;
    *out = kLayout.uav7_base + (reg - DEVICEX_LOGICAL_VA_HEAP_REG);
    return true;
}

/* Slot index in the CBV_SRV_UAV heap for a UAV (space, register).  Spaces 0..5
 * keep the register bases of their SRV twins; space 6 is the first
 * storage-view array (base 8), space 7 the bounded buffers, spaces 8..18 one
 * storage-view array each at base 0. */
bool uav_slot(uint32_t space, uint32_t reg, uint32_t* out) {
    if (space < DEVICEX_LOGICAL_UNBOUNDED_SPACES) {
        if (space == 6u) {
            if (reg < kSpace6UavReg || reg >= kSpace6UavReg + DEVICEX_LOGICAL_SPACE_CAPACITY)
                return false;
            *out = kSpace6UavBase + (reg - kSpace6UavReg);
            return true;
        }
        if (reg < kLayout.srv_space_reg[space] ||
            reg >= kLayout.srv_space_reg[space] + DEVICEX_LOGICAL_SPACE_CAPACITY)
            return false;
        *out = kUavSpaceBase + space * DEVICEX_LOGICAL_SPACE_REGISTERS +
               (reg - kLayout.srv_space_reg[space]);
        return true;
    }
    if (space == DEVICEX_LOGICAL_SPACE) return uav7_slot(reg, out);
    if (space > DEVICEX_LOGICAL_LAST_SPACE || reg >= DEVICEX_LOGICAL_SPACE_REGISTERS)
        return false;
    *out = kUavHiBase + (space - 8u) * DEVICEX_LOGICAL_SPACE_REGISTERS + reg;
    return true;
}

/* Slot index in the CBV_SRV_UAV heap for a CBV (space, register). */
bool cbv_slot(uint32_t space, uint32_t reg, uint32_t* out) {
    if (reg >= DEVICEX_LOGICAL_SPACE_REGISTERS) return false;
    if (space == 0u) {
        *out = kLayout.cbv0_base + reg;
        return true;
    }
    if (space > DEVICEX_LOGICAL_LAST_SPACE) return false;
    *out = kCbvSpaceBase + (space - 1u) * DEVICEX_LOGICAL_SPACE_REGISTERS + reg;
    return true;
}

/* The bindless index a module uses to reach (space, register) in its own
 * unbounded array: the offset from the array's base register. */
uint32_t bindless_index(uint32_t space, uint32_t reg) {
    if (space < DEVICEX_LOGICAL_UNBOUNDED_SPACES) {
        if (space == 6u) return reg - kSpace6UavReg;
        return reg - kLayout.srv_space_reg[space];
    }
    if (space == DEVICEX_LOGICAL_SPACE) return reg;
    return reg; /* spaces 8..18 declare their single array at register 0 */
}

/* Heap slot a root-parameter index binds.  `false` for the sampler banks, which
 * the caller handles from the SAMPLER heap. */
bool param_slot(uint32_t index, uint32_t* out) {
    switch (index) {
    case DEVICEX_LOGICAL_PARAM_SRV_SPACE0: *out = kLayout.srv_space_base[0]; return true;
    case DEVICEX_LOGICAL_PARAM_SRV_SPACE1: *out = kLayout.srv_space_base[1]; return true;
    case DEVICEX_LOGICAL_PARAM_SRV_SPACE2: *out = kLayout.srv_space_base[2]; return true;
    case DEVICEX_LOGICAL_PARAM_SRV_SPACE3: *out = kLayout.srv_space_base[3]; return true;
    case DEVICEX_LOGICAL_PARAM_SRV_SPACE4: *out = kLayout.srv_space_base[4]; return true;
    case DEVICEX_LOGICAL_PARAM_SRV_SPACE5: *out = kLayout.srv_space_base[5]; return true;
    case DEVICEX_LOGICAL_PARAM_UAV_SPACE6: *out = kSpace6UavBase; return true;
    case DEVICEX_LOGICAL_PARAM_SRV_SPACE7: *out = kLayout.srv7_base; return true;
    case DEVICEX_LOGICAL_PARAM_UAV_SPACE7: *out = kLayout.uav7_base; return true;
    case DEVICEX_LOGICAL_PARAM_CBV_SPACE0: *out = kLayout.cbv0_base; return true;
    default: break;
    }
    if (index >= DEVICEX_LOGICAL_PARAM_UAV_SPACE0 && index < DEVICEX_LOGICAL_PARAM_UAV_SPACE8) {
        *out = kUavSpaceBase + (index - DEVICEX_LOGICAL_PARAM_UAV_SPACE0) *
                                   DEVICEX_LOGICAL_SPACE_REGISTERS;
        return true;
    }
    if (index >= DEVICEX_LOGICAL_PARAM_UAV_SPACE8 && index < DEVICEX_LOGICAL_PARAM_SRV_SPACE8) {
        *out = kUavHiBase + (index - DEVICEX_LOGICAL_PARAM_UAV_SPACE8) *
                                DEVICEX_LOGICAL_SPACE_REGISTERS;
        return true;
    }
    if (index >= DEVICEX_LOGICAL_PARAM_SRV_SPACE8 && index < DEVICEX_LOGICAL_PARAM_CBV_SPACE1) {
        *out = kSrvHiBase + (index - DEVICEX_LOGICAL_PARAM_SRV_SPACE8) *
                                DEVICEX_LOGICAL_SPACE_REGISTERS;
        return true;
    }
    if (index >= DEVICEX_LOGICAL_PARAM_CBV_SPACE1 && index < DEVICEX_LOGICAL_PARAM_COUNT) {
        *out = kCbvSpaceBase + (index - DEVICEX_LOGICAL_PARAM_CBV_SPACE1) *
                                   DEVICEX_LOGICAL_SPACE_REGISTERS;
        return true;
    }
    return false;
}

/* True the first time `bucket` overflows, so a saturated bucket is traced once
 * rather than once per refused publish. */
bool va_map_warn_first(devicex_logical_binder* b, uint32_t bucket) {
    uint64_t bit;
    uint64_t* word;
    if (!b->va_map_warned || bucket >= b->va_map_entries) return false;
    bit = 1ull << (bucket & 63u);
    word = &b->va_map_warned[bucket >> 6];
    if (*word & bit) return false;
    *word |= bit;
    return true;
}

} // namespace

/* ---------------------------------------------------------------- lifecycle */

extern "C" HRESULT devicex_logical_create(void* device, const devicex_logical_desc* desc,
                                          devicex_logical_binder** out) {
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!device) return E_POINTER;
    devicex_logical_desc local = {};
    local.struct_size = sizeof(local);
    local.version = DEVICEX_LOGICAL_DESC_VERSION;
    if (desc) {
        if (desc->struct_size && desc->struct_size < sizeof(uint32_t) * 2) return E_INVALIDARG;
        local = *desc;
    }
    const bool raw_views =
        (local.view_flags & DEVICEX_LOGICAL_VIEW_RAW_SPACE7) != 0;
    devicex_logical_binder* b = new (std::nothrow) devicex_logical_binder();
    if (!b) return E_OUTOFMEMORY;
    b->device = static_cast<ID3D12Device*>(device);
    b->device->AddRef();

    b->va_map_bytes = local.va_map_bytes ? local.va_map_bytes
                                        : DEVICEX_LOGICAL_VA_MAP_DEFAULT_BYTES;
    b->va_heap_bytes = local.va_heap_bytes ? local.va_heap_bytes
                                           : va_heap_default_bytes(b->device);
    /* A snapshot binder asks for two 4 MiB pages.  Those binders share the
     * process pool; every other size keeps a private resource so the ABI/size
     * contract in devicex_logical.h is unchanged. */
    b->heap_pooled = (b->va_heap_bytes == 2ull * DEVICEX_LOGICAL_PAGE_BYTES &&
                      getenv("DEVICEX_LOGICAL_NO_POOL") == nullptr);
    if (b->heap_pooled) {
        uint64_t pooled_bytes = 0;
        if (pool_acquire(b->device, &pooled_bytes)) b->va_heap_bytes = pooled_bytes;
        else b->heap_pooled = 0;
    }
    b->desc_map_bytes = local.desc_map_bytes ? local.desc_map_bytes
                                            : DEVICEX_LOGICAL_DESC_MAP_DEFAULT_BYTES;
    b->user_bytes = local.user_bytes ? local.user_bytes : DEVICEX_LOGICAL_USER_BYTES;
    /* page table: dword 0 is the mask, entries of 4 dwords follow. */
    b->va_map_entries = floor_pow2((uint32_t)((b->va_map_bytes - 4u) / 16u));
    b->desc_map_entries = floor_pow2((uint32_t)((b->desc_map_bytes - 4u) / 40u));
    if (b->va_map_entries == 0 || b->desc_map_entries == 0) {
        devicex_logical_destroy(b);
        return E_INVALIDARG;
    }
    b->va_map_bytes = 4u + 16ull * b->va_map_entries;
    b->desc_map_bytes = 4u + 40ull * b->desc_map_entries;
    b->pages_capacity = (uint32_t)(b->va_heap_bytes / DEVICEX_LOGICAL_PAGE_BYTES);
    /* one bit per %va_map bucket, so each overflow is traced once */
    b->va_map_warned_words = (b->va_map_entries + 63u) / 64u;
    b->va_map_warned = (uint64_t*)calloc(b->va_map_warned_words, sizeof(uint64_t));
    if (!b->va_map_warned) {
        devicex_logical_destroy(b);
        return E_OUTOFMEMORY;
    }

    /* ---- root signature: 12 descriptor tables, 24 DWORDs of the 64 budget */
    D3D12_DESCRIPTOR_RANGE ranges[DEVICEX_LOGICAL_PARAM_COUNT] = {};
    D3D12_ROOT_PARAMETER params[DEVICEX_LOGICAL_PARAM_COUNT] = {};
    auto table = [&](uint32_t index, D3D12_DESCRIPTOR_RANGE_TYPE type,
                     uint32_t base_reg, uint32_t count, uint32_t space) {
        ranges[index].RangeType = type;
        ranges[index].NumDescriptors = count;
        ranges[index].BaseShaderRegister = base_reg;
        ranges[index].RegisterSpace = space;
        ranges[index].OffsetInDescriptorsFromTableStart = 0;
        params[index].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
        params[index].DescriptorTable.NumDescriptorRanges = 1;
        params[index].DescriptorTable.pDescriptorRanges = &ranges[index];
        params[index].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    };
    table(DEVICEX_LOGICAL_PARAM_SRV_SPACE0, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0, UINT_MAX, 0);
    table(DEVICEX_LOGICAL_PARAM_SRV_SPACE1, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 3, UINT_MAX, 1);
    table(DEVICEX_LOGICAL_PARAM_SRV_SPACE2, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 5, UINT_MAX, 2);
    table(DEVICEX_LOGICAL_PARAM_SRV_SPACE3, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 6, UINT_MAX, 3);
    table(DEVICEX_LOGICAL_PARAM_SRV_SPACE4, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 4, UINT_MAX, 4);
    table(DEVICEX_LOGICAL_PARAM_SRV_SPACE5, D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 7, UINT_MAX, 5);
    table(DEVICEX_LOGICAL_PARAM_UAV_SPACE6, D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
          kSpace6UavReg, UINT_MAX, 6);
    /* space 7: t2..t9 (%desc_map t2, %va_map t9) and u10..u13 (%va_heap,
     * %user_data, and two spare UAV slots for a host probe). */
    table(DEVICEX_LOGICAL_PARAM_SRV_SPACE7, D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
          DEVICEX_LOGICAL_DESC_MAP_REG, 8, DEVICEX_LOGICAL_SPACE);
    table(DEVICEX_LOGICAL_PARAM_UAV_SPACE7, D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
          DEVICEX_LOGICAL_VA_HEAP_REG, 4, DEVICEX_LOGICAL_SPACE);
    table(DEVICEX_LOGICAL_PARAM_CBV_SPACE0, D3D12_DESCRIPTOR_RANGE_TYPE_CBV, 0,
          DEVICEX_LOGICAL_SPACE_REGISTERS, 0);
    table(DEVICEX_LOGICAL_PARAM_SAMPLERS, D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
          0, UINT_MAX, 0);
    /* space 8: the comparison bank (second half of the SAMPLER heap) */
    table(DEVICEX_LOGICAL_PARAM_COMPARISON_SAMPLERS, D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
          0, UINT_MAX, DEVICEX_LOGICAL_COMPARISON_SAMPLER_SPACE);

    /* The ranges indices 12..57 add, in the same space/register shape the
     * translator validates against (external-translator-HLSL.md, "PSO creation"): UAV and
     * SRV spaces 0..18, CBV spaces 1..18.  Appending them keeps every original
     * parameter index, range and heap slot unchanged. */
    for (uint32_t space = 0; space <= 5u; space++)
        table(DEVICEX_LOGICAL_PARAM_UAV_SPACE0 + space, D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
              kLayout.srv_space_reg[space], DEVICEX_LOGICAL_SPACE_REGISTERS, space);
    for (uint32_t space = 8u; space <= DEVICEX_LOGICAL_LAST_SPACE; space++)
        table(DEVICEX_LOGICAL_PARAM_UAV_SPACE8 + (space - 8u),
              D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 0, DEVICEX_LOGICAL_SPACE_REGISTERS, space);
    for (uint32_t space = 8u; space <= DEVICEX_LOGICAL_LAST_SPACE; space++)
        table(DEVICEX_LOGICAL_PARAM_SRV_SPACE8 + (space - 8u),
              D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0, DEVICEX_LOGICAL_SPACE_REGISTERS, space);
    for (uint32_t space = 1u; space <= DEVICEX_LOGICAL_LAST_SPACE; space++)
        table(DEVICEX_LOGICAL_PARAM_CBV_SPACE1 + (space - 1u),
              D3D12_DESCRIPTOR_RANGE_TYPE_CBV, 0, DEVICEX_LOGICAL_SPACE_REGISTERS, space);

    D3D12_ROOT_SIGNATURE_DESC rs_desc = {};
    rs_desc.NumParameters = DEVICEX_LOGICAL_PARAM_COUNT;
    rs_desc.pParameters = params;
    rs_desc.NumStaticSamplers = 0;
    rs_desc.pStaticSamplers = nullptr;
    rs_desc.Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;

    ID3DBlob* blob = nullptr;
    ID3DBlob* errors = nullptr;
    HRESULT hr = D3D12SerializeRootSignature(&rs_desc, D3D_ROOT_SIGNATURE_VERSION_1,
                                             &blob, &errors);
    if (FAILED(hr) || !blob) {
        if (errors) {
            std::fprintf(stderr, "[logical] root-signature serialization failed: %.*s\n",
                         (int)errors->GetBufferSize(),
                         (const char*)errors->GetBufferPointer());
            errors->Release();
        }
        devicex_logical_destroy(b);
        return FAILED(hr) ? hr : E_FAIL;
    }
    hr = b->device->CreateRootSignature(
        0, blob->GetBufferPointer(), blob->GetBufferSize(),
        __uuidof(ID3D12RootSignature), (void**)&b->root);
    if (errors) errors->Release();
    if (FAILED(hr) || !b->root) {
        blob->Release();
        std::fprintf(stderr, "[logical] CreateRootSignature HRESULT=0x%08lx\n",
                     (unsigned long)hr);
        devicex_logical_destroy(b);
        return FAILED(hr) ? hr : E_FAIL;
    }
    /* kept: a stream PSO reuses this signature, it is never re-serialized */
    b->root_blob = blob;

    /* ---- space 7 buffers */
    const D3D12_RESOURCE_STATES srv_state =
        (D3D12_RESOURCE_STATES)(D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE |
                                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    b->va_map = make_buffer(b->device, b->va_map_bytes, D3D12_HEAP_TYPE_DEFAULT,
                            srv_state, D3D12_RESOURCE_FLAG_NONE);
    b->desc_map = make_buffer(b->device, b->desc_map_bytes, D3D12_HEAP_TYPE_DEFAULT,
                              srv_state, D3D12_RESOURCE_FLAG_NONE);
    if (b->heap_pooled) {
        /* one reference of our own for the binder */
        b->va_heap = g_heap_pool.resource;
        if (b->va_heap) b->va_heap->AddRef();
    } else {
        b->va_heap = make_buffer(b->device, b->va_heap_bytes, D3D12_HEAP_TYPE_DEFAULT,
                                 D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                                 D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    }
    b->user = make_buffer(b->device, b->user_bytes, D3D12_HEAP_TYPE_DEFAULT,
                          D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                          D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    b->va_map_state = srv_state;
    b->desc_map_state = srv_state;
    b->va_heap_state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    b->user_state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    if (!b->va_map || !b->desc_map || !b->va_heap || !b->user) {
        devicex_logical_destroy(b);
        return E_OUTOFMEMORY;
    }

    /* CPU mirrors.  The staging buffer (and va_heap_readback) are allocated
     * lazily on first use; see ensure_staging(). */
    b->va_map_cpu = calloc(1, (size_t)b->va_map_bytes);
    b->desc_map_cpu = calloc(1, (size_t)b->desc_map_bytes);
    b->user_cpu = calloc(1, (size_t)b->user_bytes);
    if (b->heap_pooled) b->va_heap_cpu = g_heap_pool.cpu;
    else b->va_heap_cpu = calloc(1, (size_t)b->va_heap_bytes);
    b->upload_staging_bytes = b->va_map_bytes + b->desc_map_bytes + b->user_bytes + 256u * 1024u;
    if (b->upload_staging_bytes < 384u * 1024u) b->upload_staging_bytes = 384u * 1024u;
    /* The staging buffer is allocated on the first upload, not here: a binder
     * that only holds descriptors (or a snapshot slot that never draws) must
     * not reserve 2 MiB of UPLOAD memory.  At the 2,048-slot cap the eager
     * allocation exhausted VRAM before the last few binders were created. */
    if (!b->va_map_cpu || !b->desc_map_cpu || !b->user_cpu || !b->va_heap_cpu) {
        std::fprintf(stderr, "[logical] host mirror allocation failed\n");
        devicex_logical_destroy(b);
        return E_OUTOFMEMORY;
    }
    /* mask dwords: entries - 1 */
    ((uint32_t*)b->va_map_cpu)[0] = b->va_map_entries - 1u;
    ((uint32_t*)b->desc_map_cpu)[0] = b->desc_map_entries - 1u;

    /* ---- descriptor heaps */
    D3D12_DESCRIPTOR_HEAP_DESC heap_desc = {};
    heap_desc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    heap_desc.NumDescriptors = kLayout.total;
    heap_desc.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    heap_desc.NodeMask = 0;
    if (FAILED(b->device->CreateDescriptorHeap(&heap_desc, __uuidof(ID3D12DescriptorHeap),
                                               (void**)&b->srv_heap))) {
        std::fprintf(stderr, "[logical] CreateDescriptorHeap(%u) failed\n",
                     heap_desc.NumDescriptors);
        devicex_logical_destroy(b);
        return E_OUTOFMEMORY;
    }
    b->srv_cpu = b->srv_heap->GetCPUDescriptorHandleForHeapStart();
    b->srv_gpu = b->srv_heap->GetGPUDescriptorHandleForHeapStart();
    b->srv_inc = b->device->GetDescriptorHandleIncrementSize(
        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);

    heap_desc.Type = D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER;
    heap_desc.NumDescriptors = kLayout.sampler_total;
    /* Deferred: ensure_sampler_heap() on first S# publish (see its comment). */

    /* ---- space 7 views */
    auto slot_cpu = [&](uint32_t slot) {
        D3D12_CPU_DESCRIPTOR_HANDLE h = b->srv_cpu;
        h.ptr += (SIZE_T)slot * b->srv_inc;
        return h;
    };
    D3D12_SHADER_RESOURCE_VIEW_DESC bview = {};
    bview.Format = raw_views ? DXGI_FORMAT_R32_TYPELESS : DXGI_FORMAT_R32_UINT;
    bview.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
    bview.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    bview.Buffer.FirstElement = 0;
    bview.Buffer.NumElements = (UINT)(b->va_map_bytes / 4u);
    bview.Buffer.StructureByteStride = 0;
    bview.Buffer.Flags = raw_views ? D3D12_BUFFER_SRV_FLAG_RAW
                                   : D3D12_BUFFER_SRV_FLAG_NONE;
    uint32_t slot = 0;
    if (!srv_slot(DEVICEX_LOGICAL_SPACE, DEVICEX_LOGICAL_VA_MAP_REG, &slot)) {
        std::fprintf(stderr, "[logical] slot mapping for t9 space7 failed\n");
        devicex_logical_destroy(b);
        return E_FAIL;
    }
    b->device->CreateShaderResourceView(b->va_map, &bview, slot_cpu(slot));
    bview.Buffer.NumElements = (UINT)(b->desc_map_bytes / 4u);
    if (!srv_slot(DEVICEX_LOGICAL_SPACE, DEVICEX_LOGICAL_DESC_MAP_REG, &slot)) {
        devicex_logical_destroy(b);
        return E_FAIL;
    }
    b->device->CreateShaderResourceView(b->desc_map, &bview, slot_cpu(slot));

    D3D12_UNORDERED_ACCESS_VIEW_DESC uview = {};
    uview.Format = raw_views ? DXGI_FORMAT_R32_TYPELESS : DXGI_FORMAT_R32_UINT;
    uview.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
    uview.Buffer.FirstElement = 0;
    uview.Buffer.NumElements = (UINT)(b->va_heap_bytes / 4u);
    uview.Buffer.StructureByteStride = 0;
    uview.Buffer.CounterOffsetInBytes = 0;
    uview.Buffer.Flags = raw_views ? D3D12_BUFFER_UAV_FLAG_RAW
                                   : D3D12_BUFFER_UAV_FLAG_NONE;
    if (!uav7_slot(DEVICEX_LOGICAL_VA_HEAP_REG, &slot)) {
        devicex_logical_destroy(b);
        return E_FAIL;
    }
    b->device->CreateUnorderedAccessView(b->va_heap, nullptr, &uview, slot_cpu(slot));
    uview.Buffer.NumElements = (UINT)(b->user_bytes / 4u);
    if (!uav7_slot(DEVICEX_LOGICAL_USER_REG, &slot)) {
        devicex_logical_destroy(b);
        return E_FAIL;
    }
    b->device->CreateUnorderedAccessView(b->user, nullptr, &uview, slot_cpu(slot));

    /* ---- private upload queue */
    if (!shared_queue_get(b->device)) {
        std::fprintf(stderr, "[logical] shared upload queue creation failed\n");
        devicex_logical_destroy(b);
        return E_FAIL;
    }

    b->stats.struct_size = sizeof(b->stats);
    b->stats.version = DEVICEX_LOGICAL_STATS_VERSION;
    b->stats.unbounded_ranges = DEVICEX_LOGICAL_UNBOUNDED_SPACES + 2u; /* + both sampler banks */
    b->stats.root_parameters = DEVICEX_LOGICAL_PARAM_COUNT;
    /* Every parameter is a single-range descriptor table, which costs one DWORD
     * of the 64-DWORD root-signature budget. */
    b->stats.root_signature_dwords = DEVICEX_LOGICAL_PARAM_COUNT;
    b->stats.va_map_bytes = (uint32_t)b->va_map_bytes;
    b->stats.va_heap_bytes = (uint32_t)b->va_heap_bytes;
    b->stats.desc_map_bytes = (uint32_t)b->desc_map_bytes;

    /* Publish the zeroed tables once so a dispatch never reads uninitialised
     * memory even when the host publishes nothing. */
    devicex_logical_tables_commit(b);
    *out = b;
    return S_OK;
}

extern "C" void devicex_logical_destroy(devicex_logical_binder* b) {
    if (!b) return;
    if (b->fence_event) CloseHandle(b->fence_event);
    if (b->list) b->list->Release();
    if (b->allocator) b->allocator->Release();
    if (b->fence) b->fence->Release();
    if (b->queue) b->queue->Release();
    if (b->sampler_heap) b->sampler_heap->Release();
    if (b->srv_heap) b->srv_heap->Release();
    if (b->upload_staging) b->upload_staging->Release();
    if (b->va_heap_readback) b->va_heap_readback->Release();
    if (b->va_heap_staging) b->va_heap_staging->Release();
    if (b->user) b->user->Release();
    if (b->desc_map) b->desc_map->Release();
    if (b->va_heap) b->va_heap->Release();
    if (b->va_map) b->va_map->Release();
    if (b->root) b->root->Release();
    if (b->root_blob) b->root_blob->Release();
    if (b->heap_pooled) {
        for (uint32_t i = 0; i < b->pool_guest_n; i++) pool_unlease(b->pool_guest[i]);
        b->pool_guest_n = 0;
    }
    if (b->device) b->device->Release();
    free(b->va_map_cpu);
    free(b->desc_map_cpu);
    free(b->user_cpu);
    if (!b->heap_pooled) free(b->va_heap_cpu);
    if (b->heap_pooled) pool_release();
    free(b->va_map_warned);
    delete b;
}

extern "C" void* devicex_logical_root_signature(devicex_logical_binder* b) {
    return b ? b->root : nullptr;
}

extern "C" uint32_t devicex_logical_default_va_heap_bytes(void* device) {
    return va_heap_default_bytes(static_cast<ID3D12Device*>(device));
}

/* -------------------------------------------------------------------- bind */

extern "C" HRESULT devicex_logical_bind(devicex_logical_binder* b, void* command_list,
                                        uint32_t graphics) {
    if (!b || !command_list) return E_POINTER;
    ID3D12GraphicsCommandList* list =
        static_cast<ID3D12GraphicsCommandList*>(command_list);
    ID3D12DescriptorHeap* samp_heap = b->sampler_heap;
    D3D12_GPU_DESCRIPTOR_HANDLE samp_gpu = b->sampler_gpu;
    uint32_t samp_inc = b->sampler_inc;
    if (!samp_heap) {
        ensure_default_samplers(b->device, &samp_heap, &samp_gpu, &samp_inc);
    }
    ID3D12DescriptorHeap* heaps[2] = {b->srv_heap, samp_heap};
    if (samp_heap) list->SetDescriptorHeaps(2, heaps);
    else {
        ID3D12DescriptorHeap* one[1] = {b->srv_heap};
        list->SetDescriptorHeaps(1, one);
    }
    if (graphics) list->SetGraphicsRootSignature(b->root);
    else list->SetComputeRootSignature(b->root);
    for (uint32_t i = 0; i < DEVICEX_LOGICAL_PARAM_COUNT; i++) {
        D3D12_GPU_DESCRIPTOR_HANDLE handle = {};
        if (i == DEVICEX_LOGICAL_PARAM_SAMPLERS ||
            i == DEVICEX_LOGICAL_PARAM_COMPARISON_SAMPLERS) {
            if (!samp_heap) continue;
            handle = samp_gpu;
            if (i == DEVICEX_LOGICAL_PARAM_COMPARISON_SAMPLERS)
                handle.ptr += (UINT64)kComparisonSamplerBase * samp_inc;
        } else {
            uint32_t slot = 0;
            if (!param_slot(i, &slot)) continue;
            handle = b->srv_gpu;
            handle.ptr += (UINT64)slot * b->srv_inc;
        }
        if (graphics) list->SetGraphicsRootDescriptorTable(i, handle);
        else list->SetComputeRootDescriptorTable(i, handle);
    }
    b->stats.binds++;
    return S_OK;
}

extern "C" HRESULT devicex_logical_bind_graphics(devicex_logical_binder* b,
                                                 void* command_list) {
    if (!b || !command_list) return E_POINTER;
    if (static_cast<ID3D12GraphicsCommandList*>(command_list)->GetType() !=
        D3D12_COMMAND_LIST_TYPE_DIRECT) return E_INVALIDARG;
    return devicex_logical_bind(b, command_list, 1u);
}

/* --------------------------------------------------- stream PSO descriptors */

namespace {

constexpr size_t kNoRecord = (size_t)-1;

/* The PC D3D12_PIPELINE_STATE_STREAM_DESC is a sequence of 8-byte-aligned
 * records: the 4-byte subobject type, padding to the payload's alignment, then
 * the payload.  There is no size field, so the record size comes from the type
 * (the CD3DX12_PIPELINE_STATE_STREAM_SUBOBJECT layout); it is derived from
 * sizeof() here, never assumed.  `record` is the whole 8-aligned record, `data`
 * is where the payload starts. */
bool stream_record(uint32_t type, uint32_t* record, uint32_t* data) {
    uint32_t payload = 0;
    uint32_t align = 4;
    auto pick = [&](uint32_t bytes, uint32_t at) {
        payload = bytes;
        align = at;
    };
    switch (type) {
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE:
        pick((uint32_t)sizeof(ID3D12RootSignature*), 8); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS:
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS:
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DS:
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_HS:
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_GS:
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS:
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS:
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS:
        pick((uint32_t)sizeof(D3D12_SHADER_BYTECODE), 8); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_STREAM_OUTPUT:
        pick((uint32_t)sizeof(D3D12_STREAM_OUTPUT_DESC), 8); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND:
        pick((uint32_t)sizeof(D3D12_BLEND_DESC), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK:
        pick((uint32_t)sizeof(UINT), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER:
        pick((uint32_t)sizeof(D3D12_RASTERIZER_DESC), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL:
        pick((uint32_t)sizeof(D3D12_DEPTH_STENCIL_DESC), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT:
        pick((uint32_t)sizeof(D3D12_INPUT_LAYOUT_DESC), 8); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_IB_STRIP_CUT_VALUE:
        pick((uint32_t)sizeof(D3D12_INDEX_BUFFER_STRIP_CUT_VALUE), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY:
        pick((uint32_t)sizeof(D3D12_PRIMITIVE_TOPOLOGY_TYPE), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS:
        pick((uint32_t)sizeof(D3D12_RT_FORMAT_ARRAY), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT:
        pick((uint32_t)sizeof(DXGI_FORMAT), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC:
        pick((uint32_t)sizeof(DXGI_SAMPLE_DESC), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_NODE_MASK:
        pick((uint32_t)sizeof(UINT), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO:
        pick((uint32_t)sizeof(D3D12_CACHED_PIPELINE_STATE), 8); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_FLAGS:
        pick((uint32_t)sizeof(D3D12_PIPELINE_STATE_FLAGS), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1:
        pick((uint32_t)sizeof(D3D12_DEPTH_STENCIL_DESC1), 4); break;
    case D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VIEW_INSTANCING:
        pick((uint32_t)sizeof(D3D12_VIEW_INSTANCING_DESC), 8); break;
    /* 26..28 (DEPTH_STENCIL2, RASTERIZER1, RASTERIZER2) postdate this header:
     * the payload sizes are the 10.0.26100 ones the proxy's table also uses. */
    case 26u: pick(60u, 4); break;
    case 27u: pick(44u, 4); break;
    case 28u: pick(44u, 4); break;
    default: return false;
    }
    const uint32_t offset = align >= 8u ? 8u : 4u;
    if (record) *record = round_up(offset + payload, 8u);
    if (data) *data = offset;
    return true;
}

/* Walk a PC-layout stream and find its first ROOT_SIGNATURE record.  Returns
 * false when the records do not exactly cover `size` (nothing is read past it);
 * *rs_at is kNoRecord when the stream names no signature. */
bool stream_find_root(const unsigned char* buffer, size_t size, size_t* rs_at,
                      size_t* rs_data) {
    size_t pos = 0;
    size_t at = kNoRecord;
    size_t data_at = 0;
    if (!buffer || size < 8u) return false;
    while (pos + 8u <= size) {
        uint32_t type = 0;
        uint32_t record = 0;
        uint32_t data = 0;
        std::memcpy(&type, buffer + pos, 4);
        if (!stream_record(type, &record, &data)) return false;
        if (record < 8u || pos + record > size) return false;
        if (type == (uint32_t)D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE &&
            at == kNoRecord) {
            at = pos;
            data_at = pos + data;
        }
        pos += record;
    }
    if (pos != size) return false;
    if (rs_at) *rs_at = at;
    if (rs_data) *rs_data = data_at;
    return true;
}

} // namespace

/* Rewrite a D3D12_PIPELINE_STATE_STREAM_DESC for a --logical-hlsl module: the
 * ROOT_SIGNATURE subobject becomes the unified logical signature (replaced
 * in place, or appended when the stream names none), so a stream mesh PSO can
 * be created against it.  `root_signature` is the signature to install, NULL for
 * the binder's own (the same object devicex_logical_bind() sets, so binding
 * stays consistent).  *out_desc receives one heap block laid out as
 * {SizeInBytes, pPipelineStateSubobjectStream} followed by the subobject bytes;
 * free it with devicex_logical_stream_desc_free().  The caller's stream is never
 * written.  Fails closed (E_INVALIDARG) on a stream that cannot be walked, so a
 * caller keeps its own refusal path. */
extern "C" HRESULT devicex_logical_stream_desc(devicex_logical_binder* b,
                                               void* root_signature, const void* desc,
                                               void** out_desc) {
    const D3D12_PIPELINE_STATE_STREAM_DESC* in = nullptr;
    ID3D12RootSignature* root = nullptr;
    const unsigned char* stream = nullptr;
    unsigned char* block = nullptr;
    unsigned char* body = nullptr;
    D3D12_PIPELINE_STATE_STREAM_DESC* out = nullptr;
    size_t size = 0;
    size_t total = 0;
    size_t rs_at = 0;
    size_t rs_data = 0;
    if (!out_desc) return E_POINTER;
    *out_desc = nullptr;
    if (!b || !desc) return E_POINTER;
    root = root_signature ? static_cast<ID3D12RootSignature*>(root_signature) : b->root;
    if (!root) return E_FAIL;
    in = static_cast<const D3D12_PIPELINE_STATE_STREAM_DESC*>(desc);
    size = (size_t)in->SizeInBytes;
    stream = (const unsigned char*)in->pPipelineStateSubobjectStream;
    if (!stream || size < 8u || size > (16u << 20)) return E_INVALIDARG;
    if (!stream_find_root(stream, size, &rs_at, &rs_data)) return E_INVALIDARG;
    /* one block: the descriptor header the caller reads back, then the bytes */
    total = size + (rs_at == kNoRecord ? 16u : 0u);
    block = (unsigned char*)malloc(sizeof(D3D12_PIPELINE_STATE_STREAM_DESC) + total);
    if (!block) return E_OUTOFMEMORY;
    std::memset(block, 0, sizeof(D3D12_PIPELINE_STATE_STREAM_DESC) + total);
    body = block + sizeof(D3D12_PIPELINE_STATE_STREAM_DESC);
    std::memcpy(body, stream, size);
    if (rs_at == kNoRecord) {
        const uint32_t type = (uint32_t)D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE;
        std::memcpy(body + size, &type, 4);
        std::memcpy(body + size + 8u, &root, sizeof(root));
    } else {
        std::memcpy(body + rs_data, &root, sizeof(root));
    }
    out = (D3D12_PIPELINE_STATE_STREAM_DESC*)block;
    out->SizeInBytes = (SIZE_T)total;
    out->pPipelineStateSubobjectStream = body;
    *out_desc = block;
    return S_OK;
}

extern "C" void devicex_logical_stream_desc_free(void* desc) {
    free(desc);
}

/* ---------------------------------------------------------------- %va_map */

extern "C" int32_t devicex_logical_va_publish(devicex_logical_binder* b,
                                              const devicex_logical_va_range* ranges,
                                              uint32_t count) {
    if (!b || !ranges) return -1;
    uint32_t* map = (uint32_t*)b->va_map_cpu;
    const uint32_t mask = b->va_map_entries - 1u;
    int32_t published = 0;
    for (uint32_t r = 0; r < count; r++) {
        uint64_t va = ranges[r].va & ~(DEVICEX_LOGICAL_PAGE_BYTES - 1ull);
        uint64_t end = ranges[r].va + ranges[r].size;
        for (; va < end; va += DEVICEX_LOGICAL_PAGE_BYTES) {
            const uint32_t page = (uint32_t)(va >> DEVICEX_LOGICAL_PAGE_SHIFT);
            const uint32_t h = (kFnvOffset ^ page) * kFnvPrime;
            int placed = 0;
            for (uint32_t k = 0; k < DEVICEX_LOGICAL_VA_PROBES; k++) {
                const uint32_t slot = (h + k) & mask;
                const uint32_t at = 1u + slot * DEVICEX_LOGICAL_VA_ENTRY_DWORDS;
                if (map[at] == page) { /* already published by this binder */
                    placed = 1;
                    break;
                }
                if (map[at] == 0u) {
                    uint32_t heap_dword_base;
                    if (b->heap_pooled) {
                        int32_t lease = pool_lease(page);
                        if (lease < 0) {
                            b->stats.page_collisions++;
                            if (b->warn_fn && !b->va_heap_full_warned) {
                                char detail[224];
                                b->va_heap_full_warned = 1;
                                std::snprintf(detail, sizeof(detail),
                                              "shared %%va_heap pool is full: %u 4 MiB pages "
                                              "leased (page 0x%X, va 0x%llX); raise "
                                              "DEVICEX_LOGICAL_POOL_MB",
                                              b->pages_capacity, page,
                                              (unsigned long long)va);
                                b->warn_fn(b->warn_user, "logical.va_heap.pool_full", detail);
                            }
                            return -1;
                        }
                        heap_dword_base =
                            (uint32_t)lease * (uint32_t)(DEVICEX_LOGICAL_PAGE_BYTES / 4u);
                        if (b->pool_guest_n < 8u) b->pool_guest[b->pool_guest_n++] = page;
                    } else {
                        if (b->pages_used >= b->pages_capacity) {
                            b->stats.page_collisions++;
                            if (b->warn_fn && !b->va_heap_full_warned) {
                                char detail[192];
                                b->va_heap_full_warned = 1;
                                std::snprintf(detail, sizeof(detail),
                                              "%%va_heap is full: %u of %u 4 MiB page slots in "
                                              "use, %llu bytes requested (raise "
                                              "devicex_logical_desc.va_heap_bytes)",
                                              b->pages_used, b->pages_capacity,
                                              (unsigned long long)ranges[r].size);
                                b->warn_fn(b->warn_user, "logical.va_heap.full", detail);
                            }
                            return -1;
                        }
                        heap_dword_base =
                            b->pages_used * (uint32_t)(DEVICEX_LOGICAL_PAGE_BYTES / 4u);
                    }
                    map[at] = page;
                    map[at + 1u] = heap_dword_base;
                    map[at + 2u] = 0u;
                    map[at + 3u] = 0u;
                    if (b->va_live_n < 64u) b->va_live[b->va_live_n++] = slot;
                    else b->va_live_overflow = true;
                    if (b->va_dirty_n < 160u) b->va_dirty[b->va_dirty_n++] = slot;
                    else b->va_dirty_all = true;
                    b->pages_used++;
                    placed = 1;
                    break;
                }
            }
            if (!placed) {
                b->stats.page_collisions++;
                /* The translator probes the same 8 slots: all 8 already hold
                 * other pages, so this page cannot be published.  A ninth page
                 * in one FNV-1a bucket is the documented limit; refuse it and
                 * warn, never overwrite a live mapping.  Each bucket is traced
                 * once, not once per refused page. */
                if (b->warn_fn && va_map_warn_first(b, h & mask)) {
                    char detail[256];
                    std::snprintf(detail, sizeof(detail),
                                  "%%va_map bucket full: bucket %u has all %u probe slots taken "
                                  "by other pages; page 0x%X (va 0x%llX, %llu bytes requested) is "
                                  "refused, not overwritten",
                                  h & mask, DEVICEX_LOGICAL_VA_PROBES, page,
                                  (unsigned long long)va,
                                  (unsigned long long)ranges[r].size);
                    b->warn_fn(b->warn_user, "logical.va_map.bucket_full", detail);
                }
                return -1;
            }
            published++;
        }
    }
    b->stats.pages_published = b->pages_used;
    return published;
}

extern "C" void devicex_logical_va_clear(devicex_logical_binder* b) {
    if (!b) return;
    if (b->heap_pooled) {
        for (uint32_t i = 0; i < b->pool_guest_n; i++) pool_unlease(b->pool_guest[i]);
        b->pool_guest_n = 0;
    }
    uint32_t* map = (uint32_t*)b->va_map_cpu;
    const uint32_t mask = b->va_map_entries - 1u;
    if (b->va_live_overflow || b->va_dirty_all) {
        std::memset(map + 1, 0, (size_t)b->va_map_bytes - 4u);
        b->va_dirty_all = true;
    } else {
        /* zero only the entries that were set; they become dirty */
        for (uint32_t i = 0; i < b->va_live_n; i++) {
            std::memset(map + 1u + b->va_live[i] * DEVICEX_LOGICAL_VA_ENTRY_DWORDS, 0, 16);
            if (b->va_dirty_n < 160u) b->va_dirty[b->va_dirty_n++] = b->va_live[i];
            else b->va_dirty_all = true;
        }
    }
    b->va_live_n = 0;
    b->va_live_overflow = false;
    map[0] = mask;
    b->pages_used = 0;
    b->stats.pages_published = 0;
    /* a cleared table is a new one: an overflow may be traced again */
    if (b->va_map_warned)
        std::memset(b->va_map_warned, 0, (size_t)b->va_map_warned_words * sizeof(uint64_t));
    b->va_heap_full_warned = 0;
    if (b->heap_unknown && !b->heap_pooled) {
        std::memset(b->va_heap_cpu, 0, (size_t)b->va_heap_bytes);
    } else if (b->heap_marked) {
        for (uint32_t i = 0; i < b->heap_range_n; i++) {
            std::memset((unsigned char*)b->va_heap_cpu + b->heap_ranges[i].off, 0,
                        (size_t)b->heap_ranges[i].len);
        }
    }
    b->heap_unknown = false;
    b->heap_marked = false;
    b->heap_range_n = 0;
}

extern "C" void* devicex_logical_va_heap_ptr(devicex_logical_binder* b) {
    return b ? b->va_heap_cpu : nullptr;
}
extern "C" uint64_t devicex_logical_va_heap_bytes(devicex_logical_binder* b) {
    return b ? b->va_heap_bytes : 0;
}

/* Byte offset of the %va_heap page holding `va`, or ~0 when the binder has no
 * mapping for it.  The offset is the one the shader computes from %va_map, so
 * a caller can copy the exact window into the right place (the pool gives pages
 * arbitrary slots). */
extern "C" uint64_t devicex_logical_va_heap_offset(devicex_logical_binder* b,
                                                   uint64_t va) {
    if (!b || !b->va_map_cpu || !b->va_map_entries) return ~0ull;
    const uint32_t page = (uint32_t)(va >> DEVICEX_LOGICAL_PAGE_SHIFT);
    const uint32_t mask = b->va_map_entries - 1u;
    const uint32_t* map = (const uint32_t*)b->va_map_cpu;
    const uint32_t h = (kFnvOffset ^ page) * kFnvPrime;
    for (uint32_t k = 0; k < DEVICEX_LOGICAL_VA_PROBES; k++) {
        const uint32_t slot = (h + k) & mask;
        const uint32_t at = 1u + slot * DEVICEX_LOGICAL_VA_ENTRY_DWORDS;
        if (map[at] == page) return (uint64_t)map[at + 1u] * 4ull;
        if (map[at] == 0u) break;
    }
    return ~0ull;
}
extern "C" const void* devicex_logical_va_map_ptr(devicex_logical_binder* b) {
    return b ? b->va_map_cpu : nullptr;
}
extern "C" const void* devicex_logical_desc_map_ptr(devicex_logical_binder* b) {
    return b ? b->desc_map_cpu : nullptr;
}
extern "C" uint32_t devicex_logical_va_map_entries(devicex_logical_binder* b) {
    return b ? b->va_map_entries : 0;
}
extern "C" uint32_t devicex_logical_desc_map_entries(devicex_logical_binder* b) {
    return b ? b->desc_map_entries : 0;
}

/* One staged copy into a DEFAULT buffer region. */
struct staged_copy {
    ID3D12Resource* dst;
    uint64_t dst_off;
    const void* src;
    uint64_t bytes;
};

/* Stage every region of one resource and upload them in a single submit. */
static bool ensure_staging(devicex_logical_binder* b) {
    if (b->upload_staging) return true;
    b->upload_staging = make_buffer(b->device, b->upload_staging_bytes,
                                    D3D12_HEAP_TYPE_UPLOAD,
                                    D3D12_RESOURCE_STATE_GENERIC_READ,
                                    D3D12_RESOURCE_FLAG_NONE);
    if (!b->upload_staging) {
        b->upload_staging_bytes = 0;
        return false;
    }
    if (!map_range(b->upload_staging, &b->upload_staging_cpu)) {
        b->upload_staging->Release();
        b->upload_staging = nullptr;
        return false;
    }
    return true;
}

static bool upload_regions(devicex_logical_binder* b, ID3D12Resource* dst,
                           D3D12_RESOURCE_STATES* tracked_state,
                           const staged_copy* c, uint32_t n,
                           D3D12_RESOURCE_STATES state_after) {
    if (!n) return true;
    if (!ensure_staging(b) || b->upload_staging_bytes < 4096u) return false;
    const uint64_t cap = b->upload_staging_bytes & ~15ull;
    uint32_t idx = 0;
    uint64_t partial_off = 0;
    while (idx < n) {
        staged_copy batch[16];
        uint64_t offs[16];
        uint32_t bn = 0;
        uint64_t at = 0;
        while (idx < n && bn < 16u) {
            const uint64_t rem = c[idx].bytes - partial_off;
            if (rem == 0u) { idx++; partial_off = 0; continue; }
            const uint64_t avail = cap - at;
            if (avail < 256u) break;
            uint64_t take = rem;
            if (take > avail) take = avail & ~15ull;
            if (take == 0u) break;
            batch[bn] = {c[idx].dst, c[idx].dst_off + partial_off,
                         (const unsigned char*)c[idx].src + partial_off, take};
            std::memcpy((unsigned char*)b->upload_staging_cpu + at, batch[bn].src, (size_t)take);
            offs[bn] = at;
            at += (take + 15ull) & ~15ull;
            bn++;
            partial_off += take;
            if (partial_off >= c[idx].bytes) { idx++; partial_off = 0; }
        }
        if (!bn) return false;
        D3D12_RANGE written = {0, (SIZE_T)at};
        b->upload_staging->Unmap(0, &written);
        b->upload_staging->Map(0, nullptr, &b->upload_staging_cpu);
        const D3D12_RESOURCE_STATES before = *tracked_state;
        const D3D12_RESOURCE_STATES after_chunk =
            (idx < n) ? D3D12_RESOURCE_STATE_COPY_DEST : state_after;
        bool ok = run_now(b, [&](ID3D12GraphicsCommandList* list) {
            barrier(list, dst, before, D3D12_RESOURCE_STATE_COPY_DEST);
            for (uint32_t i = 0; i < bn; i++)
                list->CopyBufferRegion(dst, batch[i].dst_off, b->upload_staging, offs[i],
                                       batch[i].bytes);
            barrier(list, dst, D3D12_RESOURCE_STATE_COPY_DEST, after_chunk);
        });
        if (!ok) return false;
        *tracked_state = after_chunk;
        b->stats.uploads++;
    }
    return true;
}

static bool full_upload_forced() {
    static int v = -1;
    if (v < 0) { const char* e = std::getenv("DEVICEX_LOGICAL_FULL_UPLOAD"); v = (e && e[0] == '1') ? 1 : 0; }
    return v == 1;
}

extern "C" HRESULT devicex_logical_tables_commit(devicex_logical_binder* b) {
    if (!b) return E_POINTER;
    if (full_upload_forced()) b->va_dirty_all = true;
    const D3D12_RESOURCE_STATES srv =
        (D3D12_RESOURCE_STATES)(D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE |
                                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    /* Coalesce va_map + desc_map + user into a single staging copy & GPU wait
     * (3x fewer synchronous WaitForSingleObject stalls per draw). */
    staged_copy cs[1 + 160 + 2];
    uint32_t n = 0;
    uint64_t total = 0;
    if (b->va_dirty_all) {
        cs[n++] = {b->va_map, 0, b->va_map_cpu, b->va_map_bytes};
        total += (b->va_map_bytes + 15ull) & ~15ull;
    } else {
        cs[n++] = {b->va_map, 0, b->va_map_cpu, 4};
        total += 16ull;
        for (uint32_t i = 0; i < b->va_dirty_n; i++) {
            const uint64_t off = 4ull + (uint64_t)b->va_dirty[i] * 16ull;
            cs[n++] = {b->va_map, off, (const unsigned char*)b->va_map_cpu + off, 16};
            total += 16ull;
        }
    }
    if (b->desc_dirty || full_upload_forced()) {
        cs[n++] = {b->desc_map, 0, b->desc_map_cpu, b->desc_map_bytes};
        total += (b->desc_map_bytes + 15ull) & ~15ull;
    }
    cs[n++] = {b->user, 0, b->user_cpu, b->user_bytes};
    total += (b->user_bytes + 15ull) & ~15ull;

    if (total > b->upload_staging_bytes) return E_FAIL;
    if (!ensure_staging(b)) return E_FAIL;
    uint64_t at = 0;
    uint64_t* offs = (uint64_t*)_alloca(sizeof(uint64_t) * n);
    for (uint32_t i = 0; i < n; i++) {
        std::memcpy((unsigned char*)b->upload_staging_cpu + at, cs[i].src, (size_t)cs[i].bytes);
        offs[i] = at;
        at += (cs[i].bytes + 15ull) & ~15ull;
    }
    D3D12_RANGE written = {0, (SIZE_T)at};
    b->upload_staging->Unmap(0, &written);
    b->upload_staging->Map(0, nullptr, &b->upload_staging_cpu);
    const D3D12_RESOURCE_STATES va_before = b->va_map_state;
    const D3D12_RESOURCE_STATES desc_before = b->desc_map_state;
    const D3D12_RESOURCE_STATES user_before = b->user_state;
    const bool up_desc = (b->desc_dirty || full_upload_forced());
    bool ok = run_now(b, [&](ID3D12GraphicsCommandList* list) {
        barrier(list, b->va_map, va_before, D3D12_RESOURCE_STATE_COPY_DEST);
        if (up_desc) barrier(list, b->desc_map, desc_before, D3D12_RESOURCE_STATE_COPY_DEST);
        barrier(list, b->user, user_before, D3D12_RESOURCE_STATE_COPY_DEST);
        for (uint32_t i = 0; i < n; i++)
            list->CopyBufferRegion(cs[i].dst, cs[i].dst_off, b->upload_staging, offs[i], cs[i].bytes);
        barrier(list, b->va_map, D3D12_RESOURCE_STATE_COPY_DEST, srv);
        if (up_desc) barrier(list, b->desc_map, D3D12_RESOURCE_STATE_COPY_DEST, srv);
        barrier(list, b->user, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    });
    if (!ok) return E_FAIL;
    b->va_map_state = srv;
    if (up_desc) b->desc_map_state = srv;
    b->user_state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    b->va_dirty_all = false;
    b->va_dirty_n = 0;
    b->desc_dirty = false;
    b->stats.uploads++;
    return S_OK;
}

/* Record that [off, off+len) of the %va_heap mirror was written.  Keeps up to 8
 * disjoint ranges so two 64 KiB pages 4 MiB apart upload 128 KiB, not 4.1 MiB. */
extern "C" void devicex_logical_va_heap_mark(devicex_logical_binder* b, uint64_t off,
                                             uint64_t len) {
    if (!b || !len) return;
    if (off > b->va_heap_bytes) return;
    if (off + len > b->va_heap_bytes) len = b->va_heap_bytes - off;
    uint64_t end = off + len;
    b->heap_marked = true;
    for (uint32_t i = 0; i < b->heap_range_n; i++) {
        uint64_t r0 = b->heap_ranges[i].off;
        uint64_t r1 = r0 + b->heap_ranges[i].len;
        if (off <= r1 + 4096ull && end + 4096ull >= r0) {
            uint64_t n0 = off < r0 ? off : r0;
            uint64_t n1 = end > r1 ? end : r1;
            b->heap_ranges[i].off = n0;
            b->heap_ranges[i].len = n1 - n0;
            return;
        }
    }
    if (b->heap_range_n < 8u) {
        b->heap_ranges[b->heap_range_n++] = {off, len};
    } else {
        b->heap_unknown = true;
    }
}

extern "C" HRESULT devicex_logical_va_heap_commit(devicex_logical_binder* b) {
    if (!b) return E_POINTER;
    if (full_upload_forced()) b->heap_unknown = true;
    if (b->heap_marked && !b->heap_unknown && b->heap_range_n > 0u) {
        staged_copy cs[8];
        for (uint32_t i = 0; i < b->heap_range_n; i++) {
            cs[i] = {b->va_heap, b->heap_ranges[i].off,
                     (const unsigned char*)b->va_heap_cpu + b->heap_ranges[i].off,
                     b->heap_ranges[i].len};
        }
        if (!upload_regions(b, b->va_heap, &b->va_heap_state, cs, b->heap_range_n,
                            D3D12_RESOURCE_STATE_UNORDERED_ACCESS))
            return E_FAIL;
        return S_OK;
    }
    /* unmarked writer: full upload, and the next clear must zero it all.
     * Chunk the copy to the staging size so a heap larger than the staging
     * buffer (the 16 MiB test binder, or a pooled heap) still commits. */
    b->heap_unknown = true;
    {
        uint64_t chunk = b->upload_staging_bytes;
        if (chunk < 4096u) chunk = 4096u;
        chunk &= ~511ull;
        for (uint64_t off = 0; off < b->va_heap_bytes; off += chunk) {
            uint64_t len = b->va_heap_bytes - off;
            if (len > chunk) len = chunk;
            staged_copy c = {b->va_heap, off,
                             (const unsigned char*)b->va_heap_cpu + off, len};
            if (!upload_regions(b, b->va_heap, &b->va_heap_state, &c, 1,
                                D3D12_RESOURCE_STATE_UNORDERED_ACCESS))
                return E_FAIL;
        }
    }
    return S_OK;
}

extern "C" HRESULT devicex_logical_va_heap_readback(devicex_logical_binder* b) {
    if (!b) return E_POINTER;
    if (!b->va_heap_readback) {
        b->va_heap_readback = make_buffer(b->device, b->va_heap_bytes, D3D12_HEAP_TYPE_READBACK,
                                          D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE);
        if (!b->va_heap_readback || !map_range(b->va_heap_readback, &b->va_heap_readback_cpu))
            return E_OUTOFMEMORY;
    }
    const D3D12_RESOURCE_STATES before = b->va_heap_state;
    bool ok = run_now(b, [&](ID3D12GraphicsCommandList* list) {
        barrier(list, b->va_heap, before, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->CopyBufferRegion(b->va_heap_readback, 0, b->va_heap, 0, b->va_heap_bytes);
        barrier(list, b->va_heap, D3D12_RESOURCE_STATE_COPY_SOURCE, before);
    });
    if (!ok) return E_FAIL;
    std::memcpy(b->va_heap_cpu, b->va_heap_readback_cpu, (size_t)b->va_heap_bytes);
    b->stats.readbacks++;
    return S_OK;
}

/* ------------------------------------------------------------- %user_data */

extern "C" HRESULT devicex_logical_user_data(devicex_logical_binder* b,
                                             const uint32_t* dwords, uint32_t count) {
    if (!b) return E_POINTER;
    uint32_t* dst = (uint32_t*)b->user_cpu;
    const uint32_t capacity = (uint32_t)(b->user_bytes / 4u);
    std::memset(dst, 0, (size_t)b->user_bytes);
    if (dwords && count) {
        if (count > capacity) count = capacity;
        if (count > DEVICEX_LOGICAL_USER_DWORDS) count = DEVICEX_LOGICAL_USER_DWORDS;
        std::memcpy(dst, dwords, (size_t)count * 4u);
    }
    return devicex_logical_tables_commit(b);
}

extern "C" HRESULT devicex_logical_commit_on_list(devicex_logical_binder* b,
                                                  void* cmdlist_raw,
                                                  const uint32_t* dwords, uint32_t count) {
    if (!b) return E_POINTER;
    uint32_t* dst = (uint32_t*)b->user_cpu;
    const uint32_t capacity = (uint32_t)(b->user_bytes / 4u);
    std::memset(dst, 0, (size_t)b->user_bytes);
    if (dwords && count) {
        if (count > capacity) count = capacity;
        if (count > DEVICEX_LOGICAL_USER_DWORDS) count = DEVICEX_LOGICAL_USER_DWORDS;
        std::memcpy(dst, dwords, (size_t)count * 4u);
    }
    if (!cmdlist_raw || full_upload_forced() || b->heap_unknown) {
        if (b->heap_marked || b->heap_unknown) {
            HRESULT hhr = devicex_logical_va_heap_commit(b);
            if (FAILED(hhr)) return hhr;
        }
        return devicex_logical_tables_commit(b);
    }
    const D3D12_RESOURCE_STATES srv =
        (D3D12_RESOURCE_STATES)(D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE |
                                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
    staged_copy cs[8 + 1 + 160 + 2];
    uint32_t n = 0;
    uint64_t total = 0;
    const bool up_heap = (b->heap_marked && b->heap_range_n > 0u);
    if (up_heap) {
        for (uint32_t i = 0; i < b->heap_range_n; i++) {
            cs[n++] = {b->va_heap, b->heap_ranges[i].off,
                       (const unsigned char*)b->va_heap_cpu + b->heap_ranges[i].off,
                       b->heap_ranges[i].len};
            total += (b->heap_ranges[i].len + 15ull) & ~15ull;
        }
    }
    if (b->va_dirty_all) {
        cs[n++] = {b->va_map, 0, b->va_map_cpu, b->va_map_bytes};
        total += (b->va_map_bytes + 15ull) & ~15ull;
    } else {
        cs[n++] = {b->va_map, 0, b->va_map_cpu, 4};
        total += 16ull;
        for (uint32_t i = 0; i < b->va_dirty_n; i++) {
            const uint64_t off = 4ull + (uint64_t)b->va_dirty[i] * 16ull;
            cs[n++] = {b->va_map, off, (const unsigned char*)b->va_map_cpu + off, 16};
            total += 16ull;
        }
    }
    const bool up_desc = b->desc_dirty;
    if (up_desc) {
        cs[n++] = {b->desc_map, 0, b->desc_map_cpu, b->desc_map_bytes};
        total += (b->desc_map_bytes + 15ull) & ~15ull;
    }
    cs[n++] = {b->user, 0, b->user_cpu, b->user_bytes};
    total += (b->user_bytes + 15ull) & ~15ull;

    if (total > b->upload_staging_bytes) {
        if (up_heap) {
            HRESULT hhr = devicex_logical_va_heap_commit(b);
            if (FAILED(hhr)) return hhr;
        }
        return devicex_logical_tables_commit(b);
    }
    if (!ensure_staging(b)) return E_FAIL;

    uint64_t at = 0;
    uint64_t* offs = (uint64_t*)_alloca(sizeof(uint64_t) * n);
    for (uint32_t i = 0; i < n; i++) {
        std::memcpy((unsigned char*)b->upload_staging_cpu + at, cs[i].src, (size_t)cs[i].bytes);
        offs[i] = at;
        at += (cs[i].bytes + 15ull) & ~15ull;
    }

    ID3D12GraphicsCommandList* list = static_cast<ID3D12GraphicsCommandList*>(cmdlist_raw);
    D3D12_RESOURCE_BARRIER pre[4] = {};
    UINT np = 0;
    auto push_b = [&](D3D12_RESOURCE_BARRIER* arr, UINT& cnt, ID3D12Resource* res,
                      D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
        if (from == to) return;
        D3D12_RESOURCE_BARRIER& br = arr[cnt++];
        br.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        br.Transition.pResource = res;
        br.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        br.Transition.StateBefore = from;
        br.Transition.StateAfter = to;
    };
    if (up_heap) push_b(pre, np, b->va_heap, b->va_heap_state, D3D12_RESOURCE_STATE_COPY_DEST);
    push_b(pre, np, b->va_map, b->va_map_state, D3D12_RESOURCE_STATE_COPY_DEST);
    if (up_desc) push_b(pre, np, b->desc_map, b->desc_map_state, D3D12_RESOURCE_STATE_COPY_DEST);
    push_b(pre, np, b->user, b->user_state, D3D12_RESOURCE_STATE_COPY_DEST);
    if (np) list->ResourceBarrier(np, pre);

    for (uint32_t i = 0; i < n; i++)
        list->CopyBufferRegion(cs[i].dst, cs[i].dst_off, b->upload_staging, offs[i], cs[i].bytes);

    D3D12_RESOURCE_BARRIER post[4] = {};
    UINT nq = 0;
    if (up_heap) push_b(post, nq, b->va_heap, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    push_b(post, nq, b->va_map, D3D12_RESOURCE_STATE_COPY_DEST, srv);
    if (up_desc) push_b(post, nq, b->desc_map, D3D12_RESOURCE_STATE_COPY_DEST, srv);
    push_b(post, nq, b->user, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    if (nq) list->ResourceBarrier(nq, post);

    if (up_heap) b->va_heap_state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    b->va_map_state = srv;
    if (up_desc) b->desc_map_state = srv;
    b->user_state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    b->va_dirty_all = false;
    b->va_dirty_n = 0;
    b->desc_dirty = false;
    b->stats.uploads++;
    return S_OK;
}

/* ------------------------------------------------------- %desc_map / views */

extern "C" void devicex_logical_desc_map_clear(devicex_logical_binder* b) {
    if (!b || !b->desc_map_cpu || !b->desc_map_entries) return;
    if (b->desc_used == 0u) return;
    std::memset((uint32_t*)b->desc_map_cpu + 1u, 0,
                (size_t)b->desc_map_entries * DEVICEX_LOGICAL_DESC_ENTRY_DWORDS * 4u);
    b->desc_used = 0u;
    b->desc_dirty = true;
    b->stats.desc_entries = 0u;
}

extern "C" uint32_t devicex_logical_desc_map_put(devicex_logical_binder* b,
                                                 const uint32_t words[8],
                                                 uint32_t index) {
    if (!b || !words) return 0;
    if (b->desc_used >= b->desc_map_entries) {
        b->stats.desc_refusals++;
        return 0;
    }
    uint32_t* map = (uint32_t*)b->desc_map_cpu;
    const uint32_t mask = b->desc_map_entries - 1u;
    uint32_t h = kFnvOffset;
    for (uint32_t i = 0; i < DEVICEX_LOGICAL_DESC_KEY_DWORDS; i++)
        h = (h ^ words[i]) * kFnvPrime;
    for (uint32_t k = 0; k < DEVICEX_LOGICAL_DESC_PROBES; k++) {
        const uint32_t slot = (h + k) & mask;
        const uint32_t at = 1u + slot * DEVICEX_LOGICAL_DESC_ENTRY_DWORDS;
        bool same = true;
        for (uint32_t j = 0; j < DEVICEX_LOGICAL_DESC_KEY_DWORDS; j++)
            if (map[at + j] != words[j]) { same = false; break; }
        if (same) {
            if (map[at + DEVICEX_LOGICAL_DESC_KEY_DWORDS] != index) {
                map[at + DEVICEX_LOGICAL_DESC_KEY_DWORDS] = index;
                b->desc_dirty = true;
            }
            return index;
        }
        if (map[at] == 0u && map[at + 1u] == 0u) {
            for (uint32_t j = 0; j < DEVICEX_LOGICAL_DESC_KEY_DWORDS; j++)
                map[at + j] = words[j];
            map[at + DEVICEX_LOGICAL_DESC_KEY_DWORDS] = index;
            map[at + DEVICEX_LOGICAL_DESC_KEY_DWORDS + 1u] = 0u;
            b->desc_used++;
            b->desc_dirty = true;
            b->stats.desc_entries = b->desc_used;
            return index;
        }
    }
    b->stats.desc_refusals++;
    return 0;
}

extern "C" uint32_t devicex_logical_image(devicex_logical_binder* b, uint32_t space,
                                          uint32_t reg, const devicex_xdesc_tdesc* t,
                                          const uint32_t words[8], void* resource,
                                          char* why, size_t why_size) {
    if (why && why_size) why[0] = '\0';
    if (!b || !t || !resource) {
        if (why && why_size) std::snprintf(why, why_size, "null image argument");
        if (b) b->stats.desc_refusals++;
        return 0;
    }
    uint32_t slot = 0;
    if (!srv_slot(space, reg, &slot)) {
        if (why && why_size)
            std::snprintf(why, why_size, "space %u register %u is not in the root signature",
                          space, reg);
        b->stats.desc_refusals++;
        return 0;
    }
    D3D12_CPU_DESCRIPTOR_HANDLE handle = b->srv_cpu;
    handle.ptr += (SIZE_T)slot * b->srv_inc;
    devicex_xdesc_tdesc tc = *t;
    {
        ID3D12Resource* res = static_cast<ID3D12Resource*>(resource);
        D3D12_RESOURCE_DESC rd = res->GetDesc();
        if (rd.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER ||
            (rd.Flags & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)) {
            if (why && why_size) std::snprintf(why, why_size, "resource is buffer or denies SRV");
            b->stats.desc_refusals++;
            return 0;
        }
        uint32_t max_mips = rd.MipLevels ? rd.MipLevels : 1u;
        if (tc.base_level >= max_mips) tc.base_level = 0u;
        if (tc.mip_levels == 0u || tc.mip_levels > max_mips - tc.base_level)
            tc.mip_levels = max_mips - tc.base_level;
        if (tc.mip_levels == 0u) tc.mip_levels = 1u;
        if (rd.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE1D) {
            uint32_t max_arr = rd.DepthOrArraySize ? rd.DepthOrArraySize : 1u;
            if (tc.type != 8u && tc.type != 12u) tc.type = (max_arr > 1u) ? 12u : 8u;
            if (tc.type == 12u) {
                if (tc.base_array >= max_arr) tc.base_array = 0u;
                if (tc.array_size == 0u || tc.array_size > max_arr - tc.base_array)
                    tc.array_size = max_arr - tc.base_array;
            }
        } else if (rd.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D) {
            uint32_t max_arr = rd.DepthOrArraySize ? rd.DepthOrArraySize : 1u;
            if (rd.SampleDesc.Count > 1u) {
                tc.type = (max_arr > 1u && tc.type == 15u) ? 15u : 14u;
            } else if (tc.type == 11u) {
                if (max_arr < 6u) tc.type = 9u;
            } else if (tc.type == 13u) {
                if (tc.base_array >= max_arr) tc.base_array = 0u;
                if (tc.array_size == 0u || tc.array_size > max_arr - tc.base_array)
                    tc.array_size = max_arr - tc.base_array;
            } else if (tc.type != 9u) {
                tc.type = 9u;
            }
        } else if (rd.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D) {
            tc.type = 10u;
            tc.array_size = 1u;
            tc.base_array = 0u;
        }
        /* Sanitize depth/typeless/fallback formats so CreateSRV never removes the device. */
        DXGI_FORMAT rf = rd.Format;
        DXGI_FORMAT vf = (DXGI_FORMAT)tc.dxgi_format;
        if (vf == DXGI_FORMAT_D32_FLOAT) vf = DXGI_FORMAT_R32_FLOAT;
        else if (vf == DXGI_FORMAT_D24_UNORM_S8_UINT) vf = DXGI_FORMAT_R24_UNORM_X8_TYPELESS;
        else if (vf == DXGI_FORMAT_D16_UNORM) vf = DXGI_FORMAT_R16_UNORM;
        else if (vf == DXGI_FORMAT_D32_FLOAT_S8X24_UINT) vf = DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS;
        if (rf == DXGI_FORMAT_D32_FLOAT) vf = DXGI_FORMAT_R32_FLOAT;
        else if (rf == DXGI_FORMAT_D24_UNORM_S8_UINT) vf = DXGI_FORMAT_R24_UNORM_X8_TYPELESS;
        else if (rf == DXGI_FORMAT_D16_UNORM) vf = DXGI_FORMAT_R16_UNORM;
        else if (rf == DXGI_FORMAT_D32_FLOAT_S8X24_UINT) vf = DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS;
        else if (rf == DXGI_FORMAT_R32G8X24_TYPELESS &&
                 vf != DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS &&
                 vf != DXGI_FORMAT_X32_TYPELESS_G8X24_UINT) vf = DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS;
        else if (rf == DXGI_FORMAT_R24G8_TYPELESS &&
                 vf != DXGI_FORMAT_R24_UNORM_X8_TYPELESS &&
                 vf != DXGI_FORMAT_X24_TYPELESS_G8_UINT) vf = DXGI_FORMAT_R24_UNORM_X8_TYPELESS;
        else if (rf == DXGI_FORMAT_R8G8B8A8_UNORM &&
                 ((uint32_t)vf < 27u || (uint32_t)vf > 32u)) vf = DXGI_FORMAT_R8G8B8A8_UNORM;
        else if (rf != DXGI_FORMAT_UNKNOWN &&
                 rf != DXGI_FORMAT_R32G32B32A32_TYPELESS &&
                 rf != DXGI_FORMAT_R32G32B32_TYPELESS &&
                 rf != DXGI_FORMAT_R16G16B16A16_TYPELESS &&
                 rf != DXGI_FORMAT_R32G32_TYPELESS &&
                 rf != DXGI_FORMAT_R32G8X24_TYPELESS &&
                 rf != DXGI_FORMAT_R10G10B10A2_TYPELESS &&
                 rf != DXGI_FORMAT_R8G8B8A8_TYPELESS &&
                 rf != DXGI_FORMAT_R16G16_TYPELESS &&
                 rf != DXGI_FORMAT_R32_TYPELESS &&
                 rf != DXGI_FORMAT_R24G8_TYPELESS &&
                 rf != DXGI_FORMAT_R8G8_TYPELESS &&
                 rf != DXGI_FORMAT_R16_TYPELESS &&
                 rf != DXGI_FORMAT_R8_TYPELESS &&
                 rf != DXGI_FORMAT_BC1_TYPELESS &&
                 rf != DXGI_FORMAT_BC2_TYPELESS &&
                 rf != DXGI_FORMAT_BC3_TYPELESS &&
                 rf != DXGI_FORMAT_BC4_TYPELESS &&
                 rf != DXGI_FORMAT_BC5_TYPELESS &&
                 rf != DXGI_FORMAT_B8G8R8A8_TYPELESS &&
                 rf != DXGI_FORMAT_BC6H_TYPELESS &&
                 rf != DXGI_FORMAT_BC7_TYPELESS &&
                 vf != rf) {
            /* Typed resource requires exact matching SRV format. */
            vf = rf;
        }
        tc.dxgi_format = (int32_t)vf;
    }
    D3D12_SHADER_RESOURCE_VIEW_DESC view = {};
    srv_desc_for(&tc, &view);
    b->device->CreateShaderResourceView(static_cast<ID3D12Resource*>(resource), &view,
                                       handle);
    {
        HRESULT rr = b->device->GetDeviceRemovedReason();
        if (FAILED(rr)) {
            D3D12_RESOURCE_DESC rd = static_cast<ID3D12Resource*>(resource)->GetDesc();
            std::fprintf(stderr,
                         "[logical] CreateSRV REMOVED device hr=0x%08lx res=(dim=%u %llux%ux%u mips=%u fmt=%u flg=0x%x sc=%u) view=(dim=%u fmt=%u t=%u cm=0x%x raw_cm=0x%x mip=%u/%u slot=%u)\n",
                         (unsigned long)rr, (unsigned)rd.Dimension,
                         (unsigned long long)rd.Width, (unsigned)rd.Height,
                         (unsigned)rd.DepthOrArraySize, (unsigned)rd.MipLevels,
                         (unsigned)rd.Format, (unsigned)rd.Flags, (unsigned)rd.SampleDesc.Count,
                         (unsigned)view.ViewDimension, (unsigned)view.Format, (unsigned)tc.type,
                         (unsigned)view.Shader4ComponentMapping, (unsigned)t->component_mapping,
                         (unsigned)tc.base_level, (unsigned)tc.mip_levels, (unsigned)slot);
            std::fflush(stderr);
        }
    }
    b->stats.images_created++;
    if (space < DEVICEX_LOGICAL_UNBOUNDED_SPACES) b->live_space[space]++;
    const uint32_t index = bindless_index(space, reg);
    return devicex_logical_desc_map_put(b, words, index);
}

extern "C" uint32_t devicex_logical_storage_image(devicex_logical_binder* b, uint32_t space,
                                                  uint32_t reg, const devicex_xdesc_tdesc* t,
                                                  const uint32_t words[8], void* resource,
                                                  char* why, size_t why_size) {
    if (why && why_size) why[0] = '\0';
    if (!b || !t || !resource) {
        if (why && why_size) std::snprintf(why, why_size, "null storage-image argument");
        if (b) b->stats.desc_refusals++;
        return 0;
    }
    uint32_t slot = 0;
    if (!uav_slot(space, reg, &slot)) {
        if (why && why_size)
            std::snprintf(why, why_size,
                          "UAV space %u register %u is not in the root signature",
                          space, reg);
        b->stats.desc_refusals++;
        return 0;
    }
    D3D12_CPU_DESCRIPTOR_HANDLE handle = b->srv_cpu;
    handle.ptr += (SIZE_T)slot * b->srv_inc;
    devicex_xdesc_tdesc tc = *t;
    {
        ID3D12Resource* res = static_cast<ID3D12Resource*>(resource);
        D3D12_RESOURCE_DESC rd = res->GetDesc();
        if (!(rd.Flags & D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) ||
            rd.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER ||
            rd.SampleDesc.Count > 1u) {
            if (why && why_size) std::snprintf(why, why_size, "resource cannot bind texture UAV");
            b->stats.desc_refusals++;
            return 0;
        }
        uint32_t max_mips = rd.MipLevels ? rd.MipLevels : 1u;
        uint32_t max_arr = rd.DepthOrArraySize ? rd.DepthOrArraySize : 1u;
        if (tc.base_level >= max_mips) tc.base_level = 0u;
        if (rd.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE1D) {
            if (tc.type != 8u && tc.type != 12u) tc.type = (max_arr > 1u) ? 12u : 8u;
            if (tc.type == 12u) {
                if (tc.base_array >= max_arr) tc.base_array = 0u;
                if (tc.array_size == 0u || tc.array_size > max_arr - tc.base_array)
                    tc.array_size = max_arr - tc.base_array;
            }
        } else if (rd.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D) {
            if (tc.type != 9u && tc.type != 13u) tc.type = (max_arr > 1u) ? 13u : 9u;
            if (tc.type == 13u) {
                if (tc.base_array >= max_arr) tc.base_array = 0u;
                if (tc.array_size == 0u || tc.array_size > max_arr - tc.base_array)
                    tc.array_size = max_arr - tc.base_array;
            }
        } else if (rd.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D) {
            tc.type = 10u;
            uint32_t d_mip = max_arr >> tc.base_level;
            if (d_mip == 0u) d_mip = 1u;
            if (tc.depth == 0u || tc.depth > d_mip) tc.depth = d_mip;
        }
        DXGI_FORMAT rf = rd.Format;
        DXGI_FORMAT vf = (DXGI_FORMAT)tc.dxgi_format;
        if (vf == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB) vf = DXGI_FORMAT_R8G8B8A8_UNORM;
        else if (vf == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB) vf = DXGI_FORMAT_B8G8R8A8_UNORM;
        if (rf == DXGI_FORMAT_R8G8B8A8_TYPELESS && vf == DXGI_FORMAT_R8G8B8A8_TYPELESS)
            vf = DXGI_FORMAT_R8G8B8A8_UNORM;
        else if (rf != DXGI_FORMAT_UNKNOWN &&
                 rf != DXGI_FORMAT_R32G32B32A32_TYPELESS &&
                 rf != DXGI_FORMAT_R16G16B16A16_TYPELESS &&
                 rf != DXGI_FORMAT_R32G32_TYPELESS &&
                 rf != DXGI_FORMAT_R10G10B10A2_TYPELESS &&
                 rf != DXGI_FORMAT_R8G8B8A8_TYPELESS &&
                 rf != DXGI_FORMAT_R16G16_TYPELESS &&
                 rf != DXGI_FORMAT_R32_TYPELESS &&
                 rf != DXGI_FORMAT_R8G8_TYPELESS &&
                 rf != DXGI_FORMAT_R16_TYPELESS &&
                 rf != DXGI_FORMAT_R8_TYPELESS &&
                 rf != DXGI_FORMAT_B8G8R8A8_TYPELESS &&
                 vf != rf) {
            vf = rf;
        }
        if (vf == DXGI_FORMAT_UNKNOWN || vf == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB ||
            vf == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB ||
            vf == DXGI_FORMAT_D32_FLOAT || vf == DXGI_FORMAT_D24_UNORM_S8_UINT ||
            vf == DXGI_FORMAT_D16_UNORM || vf == DXGI_FORMAT_D32_FLOAT_S8X24_UINT ||
            ((uint32_t)vf >= 70u && (uint32_t)vf <= 99u)) {
            if (why && why_size) std::snprintf(why, why_size, "format %u not UAV-compatible", (unsigned)vf);
            b->stats.desc_refusals++;
            return 0;
        }
        tc.dxgi_format = (int32_t)vf;
    }
    D3D12_UNORDERED_ACCESS_VIEW_DESC view = {};
    if (!uav_desc_for(&tc, &view)) {
        if (why && why_size)
            std::snprintf(why, why_size, "image type %s has no D3D12 UAV view",
                          t->type_name ? t->type_name : "?");
        b->stats.desc_refusals++;
        return 0;
    }
    b->device->CreateUnorderedAccessView(static_cast<ID3D12Resource*>(resource), nullptr,
                                        &view, handle);
    b->stats.images_created++;
    if (space < DEVICEX_LOGICAL_UNBOUNDED_SPACES) b->live_space[space]++;
    const uint32_t index = bindless_index(space, reg);
    return devicex_logical_desc_map_put(b, words, index);
}

extern "C" int devicex_logical_constant_buffer(devicex_logical_binder* b, uint32_t space,
                                               uint32_t reg, uint64_t gpu_va, uint32_t size,
                                               char* why, size_t why_size) {
    if (why && why_size) why[0] = '\0';
    if (!b || !gpu_va) {
        if (why && why_size) std::snprintf(why, why_size, "null constant-buffer argument");
        if (b) b->stats.desc_refusals++;
        return 0;
    }
    uint32_t slot = 0;
    if (!cbv_slot(space, reg, &slot)) {
        if (why && why_size)
            std::snprintf(why, why_size,
                          "CBV space %u register %u is not in the root signature", space, reg);
        b->stats.desc_refusals++;
        return 0;
    }
    D3D12_CONSTANT_BUFFER_VIEW_DESC view = {};
    view.BufferLocation = gpu_va & ~255ull;
    view.SizeInBytes = (size + 255u) & ~255u;
    if (view.SizeInBytes == 0) view.SizeInBytes = 256;
    if (view.SizeInBytes > 65536u) view.SizeInBytes = 65536u;
    D3D12_CPU_DESCRIPTOR_HANDLE handle = b->srv_cpu;
    handle.ptr += (SIZE_T)slot * b->srv_inc;
    b->device->CreateConstantBufferView(&view, handle);
    b->stats.images_created++;
    return 1;
}

extern "C" uint32_t devicex_logical_publish_udesc(devicex_logical_binder* b,
                                                  uint32_t space, uint32_t reg,
                                                  const uint32_t words[8],
                                                  char* why, size_t why_size) {
    if (why && why_size) why[0] = '\0';
    if (!b || !words) return 0;
    devicex_xdesc_tdesc t = {};
    if (!devicex_xdesc_decode_tdesc(words, &t)) {
        if (why && why_size) std::snprintf(why, why_size, "T# decode refused: %s", t.why);
        b->stats.desc_refusals++;
        return 0;
    }
    void* resource = nullptr;
    if (!devicex_xdesc_lookup_texture(t.base_va, &resource) || !resource) {
        if (why && why_size)
            std::snprintf(why, why_size,
                          "no registered texture at storage-view T# base 0x%llx (missing resource)",
                          (unsigned long long)t.base_va);
        b->stats.desc_refusals++;
        return 0;
    }
    return devicex_logical_storage_image(b, space, reg, &t, words, resource, why, why_size);
}

extern "C" int devicex_logical_sampler(devicex_logical_binder* b, uint32_t space,
                                       uint32_t reg, const devicex_xdesc_sdesc* s,
                                       char* why, size_t why_size) {
    if (why && why_size) why[0] = '\0';
    if (!b || !s) {
        if (why && why_size) std::snprintf(why, why_size, "null sampler argument");
        return 0;
    }
    if ((space != 0u && space != DEVICEX_LOGICAL_COMPARISON_SAMPLER_SPACE) ||
        reg >= DEVICEX_LOGICAL_SPACE_CAPACITY) {
        if (why && why_size)
            std::snprintf(why, why_size, "sampler space %u register %u is out of range",
                          space, reg);
        b->stats.desc_refusals++;
        return 0;
    }
    D3D12_SAMPLER_DESC desc = {};
    sampler_desc_for(s, &desc);
    if (!ensure_sampler_heap(b)) {
        if (why && why_size) std::snprintf(why, why_size, "sampler heap allocation failed");
        b->stats.desc_refusals++;
        return 0;
    }
    auto write = [&](uint32_t slot) {
        D3D12_CPU_DESCRIPTOR_HANDLE handle = b->sampler_cpu;
        handle.ptr += (SIZE_T)slot * b->sampler_inc;
        b->device->CreateSampler(&desc, handle);
        b->sampler_slot_used[slot] = 1;
    };
    if (space == 0u) write(reg);
    /* A mixed shader uses the same decoded S# indices in both banks. */
    desc.Filter = (D3D12_FILTER)(((uint32_t)desc.Filter & ~0x180u) | 0x80u);
    write(kComparisonSamplerBase + reg);
    b->sampler_used++;
    b->stats.samplers_created++;
    return 1;
}

extern "C" uint32_t devicex_logical_publish_tdesc(devicex_logical_binder* b,
                                                  uint32_t space, uint32_t reg,
                                                  const uint32_t words[8],
                                                  char* why, size_t why_size) {
    if (why && why_size) why[0] = '\0';
    if (!b || !words) return 0;
    devicex_xdesc_tdesc t = {};
    if (!devicex_xdesc_decode_tdesc(words, &t)) {
        if (why && why_size) std::snprintf(why, why_size, "T# decode refused: %s", t.why);
        b->stats.desc_refusals++;
        return 0;
    }
    void* resource = nullptr;
    if (!devicex_xdesc_lookup_texture(t.base_va, &resource) || !resource) {
        if (why && why_size)
            std::snprintf(why, why_size,
                          "no registered texture at T# base 0x%llx (missing resource)",
                          (unsigned long long)t.base_va);
        b->stats.desc_refusals++;
        return 0;
    }
    /* Clamp the view to the resource's real extents.  A T# that describes more
     * mips or array slices than the resource owns makes D3D12 remove the device
     * when the SRV is created, which is a hard 0x887A0005/0x887A0001 stop. */
    {
        D3D12_RESOURCE_DESC rd =
            static_cast<ID3D12Resource*>(resource)->GetDesc();
        uint32_t max_mips = rd.MipLevels ? rd.MipLevels : 1u;
        if (t.base_level >= max_mips) t.base_level = 0u;
        if (t.mip_levels > max_mips - t.base_level)
            t.mip_levels = max_mips - t.base_level;
        if (t.mip_levels == 0) t.mip_levels = 1u;
        if (rd.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D) {
            uint32_t max_arr = rd.DepthOrArraySize ? rd.DepthOrArraySize : 1u;
            if (t.type == 11u || t.type == 12u || t.type == 13u ||
                t.type == 15u) {
                if (t.base_array >= max_arr) t.base_array = 0u;
                if (t.array_size > max_arr - t.base_array)
                    t.array_size = max_arr - t.base_array;
                if (t.type == 11u && t.array_size > 6u) t.array_size = 6u;
                if (t.array_size == 0) t.array_size = 1u;
            } else {
                t.array_size = 1u;
                t.base_array = 0u;
            }
        } else if (rd.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D) {
            t.array_size = 1u;
            t.base_array = 0u;
        }
    }
    return devicex_logical_image(b, space, reg, &t, words, resource, why, why_size);
}

extern "C" uint32_t devicex_logical_publish_sdesc(devicex_logical_binder* b,
                                                  uint32_t space, uint32_t reg,
                                                  const uint32_t words[4],
                                                  char* why, size_t why_size) {
    if (why && why_size) why[0] = '\0';
    if (!b || !words) return 0;
    devicex_xdesc_sdesc s = {};
    if (!devicex_xdesc_decode_sdesc(words, &s)) {
        if (why && why_size) std::snprintf(why, why_size, "S# decode refused: %s", s.why);
        b->stats.desc_refusals++;
        return 0;
    }
    if (!devicex_logical_sampler(b, space, reg, &s, why, why_size)) return 0;
    /* The bindless index a module uses for its sampler array. */
    return reg;
}

extern "C" int devicex_logical_get_stats(devicex_logical_binder* b,
                                         devicex_logical_stats* out) {
    if (!b || !out) return 0;
    if (out->struct_size && out->struct_size < sizeof(devicex_logical_stats)) return 0;
    devicex_logical_stats snapshot = b->stats;
    snapshot.struct_size = sizeof(devicex_logical_stats);
    snapshot.version = DEVICEX_LOGICAL_STATS_VERSION;
    snapshot.pages_published = b->pages_used;
    snapshot.desc_entries = b->desc_used;
    snapshot.unbounded_ranges = DEVICEX_LOGICAL_UNBOUNDED_SPACES + 2u;
    snapshot.root_parameters = DEVICEX_LOGICAL_PARAM_COUNT;
    snapshot.root_signature_dwords = DEVICEX_LOGICAL_PARAM_COUNT;
    *out = snapshot;
    return 1;
}

extern "C" void devicex_logical_set_warn_sink(devicex_logical_binder* b,
                                              devicex_logical_warn_fn fn, void* user) {
    if (!b) return;
    b->warn_fn = fn;
    b->warn_user = user;
}

/* ---- GPU-side ExecuteIndirect argument clamping ------------------------- */
namespace {
struct indirect_clamp_state {
    SRWLOCK lock = SRWLOCK_INIT;
    ID3D12Device* dev = nullptr;
    ID3D12RootSignature* rs = nullptr;
    ID3D12PipelineState* pso = nullptr;
    bool tried = false;
};
indirect_clamp_state g_iclamp;

typedef HRESULT (WINAPI *fn_d3d_compile)(
    const void* src, SIZE_T src_len, const char* name, const void* defines,
    void* include, const char* entry, const char* target,
    UINT flags1, UINT flags2, ID3DBlob** code, ID3DBlob** errors);

bool ensure_indirect_clamp(ID3D12Device* dev) {
    AcquireSRWLockShared(&g_iclamp.lock);
    if (g_iclamp.tried && g_iclamp.dev == dev) {
        bool ok = (g_iclamp.rs && g_iclamp.pso);
        ReleaseSRWLockShared(&g_iclamp.lock);
        return ok;
    }
    ReleaseSRWLockShared(&g_iclamp.lock);

    AcquireSRWLockExclusive(&g_iclamp.lock);
    if (g_iclamp.tried && g_iclamp.dev == dev) {
        bool ok = (g_iclamp.rs && g_iclamp.pso);
        ReleaseSRWLockExclusive(&g_iclamp.lock);
        return ok;
    }
    if (g_iclamp.pso) { g_iclamp.pso->Release(); g_iclamp.pso = nullptr; }
    if (g_iclamp.rs) { g_iclamp.rs->Release(); g_iclamp.rs = nullptr; }
    g_iclamp.dev = dev;
    g_iclamp.tried = true;

    HMODULE comp_mod = LoadLibraryA("d3dcompiler_47.dll");
    fn_d3d_compile compile_fn = nullptr;
    if (comp_mod) {
        FARPROC proc = GetProcAddress(comp_mod, "D3DCompile");
        static_assert(sizeof(compile_fn) == sizeof(proc), "function pointer size");
        if (proc) std::memcpy(&compile_fn, &proc, sizeof(proc));
    }
    if (!compile_fn) {
        ReleaseSRWLockExclusive(&g_iclamp.lock);
        return false;
    }

    static const char kClampHlsl[] =
        "cbuffer C : register(b0) { uint off_b; uint stride_b; uint max_cnt; uint kind; };\n"
        "RWByteAddressBuffer args : register(u0);\n"
        "[numthreads(64, 1, 1)]\n"
        "void main(uint3 tid : SV_DispatchThreadID) {\n"
        "  uint i = tid.x;\n"
        "  if (i >= max_cnt) return;\n"
        "  uint base = off_b + i * stride_b;\n"
        "  if (kind == 0u || kind == 1u) {\n"
        "    uint c0 = args.Load(base);\n"
        "    uint c1 = args.Load(base + 4u);\n"
        "    if (c0 > 0x1000000u) c0 = 0u;\n"
        "    if (c1 > 65536u) c1 = 0u;\n"
        "    if (c0 == 0u || c1 == 0u) { c0 = 0u; c1 = 0u; }\n"
        "    args.Store(base, c0);\n"
        "    args.Store(base + 4u, c1);\n"
        "  } else if (kind == 2u) {\n"
        "    uint gx = args.Load(base);\n"
        "    uint gy = args.Load(base + 4u);\n"
        "    uint gz = args.Load(base + 8u);\n"
        "    if (gx > 65535u || gy > 65535u || gz > 65535u || (gx * gy * gz) > 0x100000u) {\n"
        "      gx = 0u; gy = 0u; gz = 0u;\n"
        "    }\n"
        "    args.Store(base, gx);\n"
        "    args.Store(base + 4u, gy);\n"
        "    args.Store(base + 8u, gz);\n"
        "  }\n"
        "}\n";

    ID3DBlob* cs_blob = nullptr;
    ID3DBlob* err_blob = nullptr;
    HRESULT hr = compile_fn(kClampHlsl, sizeof(kClampHlsl) - 1, "indirect_clamp.hlsl",
                            nullptr, nullptr, "main", "cs_5_0", 0, 0, &cs_blob, &err_blob);
    if (err_blob) err_blob->Release();
    if (FAILED(hr) || !cs_blob) {
        ReleaseSRWLockExclusive(&g_iclamp.lock);
        return false;
    }

    D3D12_ROOT_PARAMETER rp[2] = {};
    rp[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    rp[0].Constants.ShaderRegister = 0;
    rp[0].Constants.RegisterSpace = 0;
    rp[0].Constants.Num32BitValues = 4;
    rp[0].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;
    rp[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
    rp[1].Descriptor.ShaderRegister = 0;
    rp[1].Descriptor.RegisterSpace = 0;
    rp[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_ALL;

    D3D12_ROOT_SIGNATURE_DESC rsd = {};
    rsd.NumParameters = 2;
    rsd.pParameters = rp;
    ID3DBlob* rs_blob = nullptr;
    hr = D3D12SerializeRootSignature(&rsd, D3D_ROOT_SIGNATURE_VERSION_1, &rs_blob, &err_blob);
    if (err_blob) err_blob->Release();
    if (SUCCEEDED(hr) && rs_blob) {
        hr = dev->CreateRootSignature(0, rs_blob->GetBufferPointer(), rs_blob->GetBufferSize(),
                                      __uuidof(ID3D12RootSignature), (void**)&g_iclamp.rs);
        rs_blob->Release();
    }
    if (SUCCEEDED(hr) && g_iclamp.rs) {
        D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
        pd.pRootSignature = g_iclamp.rs;
        pd.CS.pShaderBytecode = cs_blob->GetBufferPointer();
        pd.CS.BytecodeLength = cs_blob->GetBufferSize();
        hr = dev->CreateComputePipelineState(&pd, __uuidof(ID3D12PipelineState),
                                             (void**)&g_iclamp.pso);
    }
    cs_blob->Release();
    bool ok = (SUCCEEDED(hr) && g_iclamp.rs && g_iclamp.pso);
    if (!ok) {
        if (g_iclamp.pso) { g_iclamp.pso->Release(); g_iclamp.pso = nullptr; }
        if (g_iclamp.rs) { g_iclamp.rs->Release(); g_iclamp.rs = nullptr; }
    }
    ReleaseSRWLockExclusive(&g_iclamp.lock);
    return ok;
}
} // namespace

extern "C" int devicex_logical_clamp_indirect(void* device_raw, void* cmdlist_raw,
                                              void* args_resource_raw, uint64_t args_offset,
                                              uint32_t byte_stride, uint32_t max_count,
                                              uint32_t kind) {
    if (!device_raw || !cmdlist_raw || !args_resource_raw || !max_count || byte_stride < 12u)
        return 0;
    if (args_offset > 0xFFFFFFFFull) return 0;
    ID3D12Device* dev = static_cast<ID3D12Device*>(device_raw);
    ID3D12GraphicsCommandList* list = static_cast<ID3D12GraphicsCommandList*>(cmdlist_raw);
    ID3D12Resource* res = static_cast<ID3D12Resource*>(args_resource_raw);
    if (!ensure_indirect_clamp(dev)) return 0;

    D3D12_RESOURCE_BARRIER b = {};
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Transition.pResource = res;
    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    b.Transition.StateBefore = D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT;
    b.Transition.StateAfter = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    list->ResourceBarrier(1, &b);

    uint32_t cvals[4] = { (uint32_t)args_offset, byte_stride, max_count, kind };
    list->SetComputeRootSignature(g_iclamp.rs);
    list->SetPipelineState(g_iclamp.pso);
    list->SetComputeRoot32BitConstants(0, 4, cvals, 0);
    list->SetComputeRootUnorderedAccessView(1, res->GetGPUVirtualAddress());
    list->Dispatch((max_count + 63u) / 64u, 1u, 1u);

    D3D12_RESOURCE_BARRIER post[2] = {};
    post[0].Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
    post[0].UAV.pResource = res;
    post[1].Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    post[1].Transition.pResource = res;
    post[1].Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    post[1].Transition.StateBefore = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    post[1].Transition.StateAfter = D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT;
    list->ResourceBarrier(2, post);
    return 1;
}
