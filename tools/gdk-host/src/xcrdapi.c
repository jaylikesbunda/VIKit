/* xcrdapi.c -- clean-room DStorageGetFactory over Win32 overlapped IO.
 *
 * The factory is a real object.  DStorageGetFactory never hands back NULL for
 * a writable out pointer, because the observed call sites do not test the
 * HRESULT before dereferencing it.
 */
#include "internal.h"
#include "gdkhost/xcrdapi.h"
#include "gdkhost/xbox_standins.h"
#include "decompress.h"

#include <stdlib.h>

#define GDKHOST_E_PENDING ((gdkhost_hresult)0x8000000A)

#define FACTORY_MAGIC 0x44534658u /* "DSFX" */
#define QUEUE_MAGIC   0x44535158u /* "DSQX" */
#define FILE_MAGIC    0x44534649u /* "DSFI" */
#define STATUS_MAGIC  0x44535341u /* "DSSA" */

/* ------------------------------------------------------------------ */
/* IIDs (public dstorage.h)                                           */
/* ------------------------------------------------------------------ */
const gdkhost_guid gdkhost_iid_IDStorageFactory = {
    0x6924ea0cu, 0xc3cdu, 0x4826u,
    { 0xb1, 0x0a, 0xf6, 0x4f, 0x4e, 0xd9, 0x27, 0xc1 }
};
const gdkhost_guid gdkhost_iid_IDStorageQueue = {
    0xcfdbd83fu, 0x9e06u, 0x4fdau,
    { 0x8e, 0xa5, 0x69, 0x04, 0x21, 0x37, 0xf4, 0x9b }
};
const gdkhost_guid gdkhost_iid_IDStorageFile = {
    0x5de95e7bu, 0x955au, 0x4868u,
    { 0xa7, 0x3c, 0x24, 0x3b, 0x29, 0xf4, 0xb8, 0xda }
};
const gdkhost_guid gdkhost_iid_IDStorageStatusArray = {
    0x82397587u, 0x7cd5u, 0x453bu,
    { 0xa0, 0x2e, 0x31, 0x37, 0x9b, 0xd6, 0x46, 0x56 }
};
static const gdkhost_guid k_iid_unknown = {
    0u, 0u, 0u, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
/* {62959D11-D45F-4884-A0A3-F7862EA243AE} -- IDStorageFactoryX2, recovered from
 * the authorized EXE image.  The title asks for this IID and then calls
 * CreateQueue2 at +0x50. */
static const gdkhost_guid k_iid_factory_x2 = {
    0x62959d11u, 0xd45fu, 0x4884u,
    { 0xa0, 0xa3, 0xf7, 0x86, 0x2e, 0xa2, 0x43, 0xae }
};
/* {43704F9F-27C6-4A9F-8815-D16527894DF4} -- IDStorageFileX, recovered from
 * the authorized EXE image.  OpenFile is asked for this IID. */
static const gdkhost_guid k_iid_file_x = {
    0x43704f9fu, 0x27c6u, 0x4a9fu,
    { 0x88, 0x15, 0xd1, 0x65, 0x27, 0x89, 0x4d, 0xf4 }
};
static gdkhost_dstorage_path_mapper g_path_mapper;

void GDKHOST_CALL gdkhost_dstorage_set_path_mapper(
    gdkhost_dstorage_path_mapper mapper)
{
    g_path_mapper = mapper;
}

static int guid_equal(const gdkhost_guid* a, const gdkhost_guid* b)
{
    return a && b && memcmp(a, b, sizeof *a) == 0;
}

static int writable_pointer(void* p, size_t size)
{
    MEMORY_BASIC_INFORMATION info;
    uintptr_t start = (uintptr_t)p;
    uintptr_t end = start + size;

    if (!p || size == 0) return 0;
    if (end < start) return 0;
    if (VirtualQuery(p, &info, sizeof info) != sizeof info) return 0;
    if (info.State != MEM_COMMIT) return 0;
    if (info.Protect & (PAGE_GUARD | PAGE_NOACCESS)) return 0;
    return (info.Protect & (PAGE_READWRITE | PAGE_WRITECOPY |
                            PAGE_EXECUTE_READWRITE |
                            PAGE_EXECUTE_WRITECOPY)) != 0;
}

/* ------------------------------------------------------------------ */
/* statistics                                                         */
/* ------------------------------------------------------------------ */
static SRWLOCK g_stats_lock = SRWLOCK_INIT;
static gdkhost_dstorage_stats g_stats;

static void stats_add(uint32_t field_offset, uint64_t amount)
{
    uint64_t* field;

    AcquireSRWLockExclusive(&g_stats_lock);
    field = (uint64_t*)((uint8_t*)&g_stats + field_offset);
    *field += amount;
    ReleaseSRWLockExclusive(&g_stats_lock);
}

#define STATS_ADD(name, amount) \
    stats_add((uint32_t)offsetof(gdkhost_dstorage_stats, name), (uint64_t)(amount))

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_get_stats(
    gdkhost_dstorage_stats* stats)
{
    gdkhost_dstorage_stats local;
    uint32_t limit;

    if (!stats) return GDKHOST_E_POINTER;
    if (stats->version > 2u) return GDKHOST_E_INVALIDARG;
    /* A version-1 caller passes the shorter size; accept it and only write
     * that many bytes so the tail of its struct is never touched. */
    limit = stats->struct_size;
    if (limit != 0u) {
        uint32_t minimum = stats->version <= 1u
                               ? (uint32_t)offsetof(gdkhost_dstorage_stats,
                                                    bytes_staged)
                               : (uint32_t)sizeof *stats;
        if (limit < minimum) return GDKHOST_E_INVALIDARG;
    } else {
        limit = (uint32_t)sizeof *stats;
    }
    if (limit > (uint32_t)sizeof local) limit = (uint32_t)sizeof local;

    memset(&local, 0, sizeof local);
    AcquireSRWLockShared(&g_stats_lock);
    local = g_stats;
    ReleaseSRWLockShared(&g_stats_lock);
    local.struct_size = limit;
    local.version = 2u;
    memcpy(stats, &local, limit);
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* status array                                                       */
/* ------------------------------------------------------------------ */
typedef struct status_entry {
    volatile LONG complete;
    gdkhost_hresult hr;
} status_entry;

typedef struct status_impl {
    uint32_t magic;
    volatile LONG refs;
    CRITICAL_SECTION lock;
    uint32_t capacity;
    status_entry* entries;
} status_impl;

static void status_array_destroy(gdkhost_IDStorageStatusArrayX* object)
{
    status_impl* impl = object ? (status_impl*)object->impl : NULL;
    if (!impl) return;
    impl->magic = 0u;
    DeleteCriticalSection(&impl->lock);
    free(impl->entries);
    free(impl);
    object->impl = NULL;
}

static gdkhost_hresult GDKHOST_CALL status_query_interface(
    gdkhost_IDStorageStatusArrayX* object, const gdkhost_guid* riid,
    void** out)
{
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!object || !object->impl) return GDKHOST_E_INVALIDARG;
    if (!riid || guid_equal(riid, &gdkhost_iid_IDStorageStatusArray) ||
        guid_equal(riid, &k_iid_unknown)) {
        object->vtbl->AddRef(object);
        *out = object;
        return GDKHOST_S_OK;
    }
    return GDKHOST_E_NOINTERFACE;
}

static uint32_t GDKHOST_CALL status_add_ref(
    gdkhost_IDStorageStatusArrayX* object)
{
    status_impl* impl = object ? (status_impl*)object->impl : NULL;
    if (!impl) return 0u;
    return (uint32_t)InterlockedIncrement(&impl->refs);
}

static uint32_t GDKHOST_CALL status_release(
    gdkhost_IDStorageStatusArrayX* object)
{
    status_impl* impl = object ? (status_impl*)object->impl : NULL;
    LONG refs;
    if (!impl) return 0u;
    refs = InterlockedDecrement(&impl->refs);
    if (refs == 0) {
        status_array_destroy(object);
        free(object);
        return 0u;
    }
    return (uint32_t)refs;
}

static uint8_t GDKHOST_CALL status_is_complete(
    gdkhost_IDStorageStatusArrayX* object, uint32_t index)
{
    status_impl* impl = object ? (status_impl*)object->impl : NULL;
    uint8_t result = 0u;
    if (!impl || impl->magic != STATUS_MAGIC || index >= impl->capacity) {
        return 0u;
    }
    EnterCriticalSection(&impl->lock);
    result = (impl->entries[index].complete != 0) ? 1u : 0u;
    LeaveCriticalSection(&impl->lock);
    return result;
}

static gdkhost_hresult GDKHOST_CALL status_get_hresult(
    gdkhost_IDStorageStatusArrayX* object, uint32_t index)
{
    status_impl* impl = object ? (status_impl*)object->impl : NULL;
    gdkhost_hresult hr;
    if (!impl || impl->magic != STATUS_MAGIC || index >= impl->capacity) {
        return GDKHOST_E_INVALIDARG;
    }
    EnterCriticalSection(&impl->lock);
    hr = impl->entries[index].hr;
    LeaveCriticalSection(&impl->lock);
    return hr;
}

static void status_set_pending(gdkhost_IDStorageStatusArrayX* object,
                               uint32_t index)
{
    status_impl* impl = object ? (status_impl*)object->impl : NULL;
    if (!impl || impl->magic != STATUS_MAGIC || index >= impl->capacity) return;
    EnterCriticalSection(&impl->lock);
    impl->entries[index].complete = 0;
    impl->entries[index].hr = GDKHOST_E_PENDING;
    LeaveCriticalSection(&impl->lock);
}

static void status_set_complete(gdkhost_IDStorageStatusArrayX* object,
                                uint32_t index, gdkhost_hresult hr)
{
    status_impl* impl = object ? (status_impl*)object->impl : NULL;
    if (!impl || impl->magic != STATUS_MAGIC || index >= impl->capacity) return;
    EnterCriticalSection(&impl->lock);
    impl->entries[index].complete = 1;
    impl->entries[index].hr = hr;
    LeaveCriticalSection(&impl->lock);
}

static const gdkhost_IDStorageStatusArrayX_vtbl g_status_vtbl = {
    status_query_interface,
    status_add_ref,
    status_release,
    status_is_complete,
    status_get_hresult
};

/* ------------------------------------------------------------------ */
/* file                                                               */
/* ------------------------------------------------------------------ */
typedef struct file_impl {
    uint32_t magic;
    volatile LONG refs;
    CRITICAL_SECTION lock;
    HANDLE handle;
    int closed;
} file_impl;

static void file_destroy(gdkhost_IDStorageFileX* object)
{
    file_impl* impl = object ? (file_impl*)object->impl : NULL;
    if (!impl) return;
    impl->magic = 0u;
    EnterCriticalSection(&impl->lock);
    if (impl->handle != INVALID_HANDLE_VALUE) {
        CloseHandle(impl->handle);
        impl->handle = INVALID_HANDLE_VALUE;
    }
    impl->closed = 1;
    LeaveCriticalSection(&impl->lock);
    DeleteCriticalSection(&impl->lock);
    free(impl);
    object->impl = NULL;
}

static gdkhost_hresult GDKHOST_CALL file_query_interface(
    gdkhost_IDStorageFileX* object, const gdkhost_guid* riid, void** out)
{
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!object || !object->impl) return GDKHOST_E_INVALIDARG;
    if (!riid || guid_equal(riid, &gdkhost_iid_IDStorageFile) ||
        guid_equal(riid, &k_iid_file_x) ||
        guid_equal(riid, &k_iid_unknown)) {
        object->vtbl->AddRef(object);
        *out = object;
        return GDKHOST_S_OK;
    }
    return GDKHOST_E_NOINTERFACE;
}

static uint32_t GDKHOST_CALL file_add_ref(gdkhost_IDStorageFileX* object)
{
    file_impl* impl = object ? (file_impl*)object->impl : NULL;
    if (!impl) return 0u;
    return (uint32_t)InterlockedIncrement(&impl->refs);
}

static uint32_t GDKHOST_CALL file_release(gdkhost_IDStorageFileX* object)
{
    file_impl* impl = object ? (file_impl*)object->impl : NULL;
    LONG refs;
    if (!impl) return 0u;
    refs = InterlockedDecrement(&impl->refs);
    if (refs == 0) {
        file_destroy(object);
        free(object);
        return 0u;
    }
    return (uint32_t)refs;
}

static void GDKHOST_CALL file_close(gdkhost_IDStorageFileX* object)
{
    file_impl* impl = object ? (file_impl*)object->impl : NULL;
    if (!impl || impl->magic != FILE_MAGIC) return;
    EnterCriticalSection(&impl->lock);
    if (impl->handle != INVALID_HANDLE_VALUE) {
        CloseHandle(impl->handle);
        impl->handle = INVALID_HANDLE_VALUE;
    }
    impl->closed = 1;
    LeaveCriticalSection(&impl->lock);
}

static gdkhost_hresult GDKHOST_CALL file_get_information(
    gdkhost_IDStorageFileX* object, void* info)
{
    file_impl* impl = object ? (file_impl*)object->impl : NULL;
    BY_HANDLE_FILE_INFORMATION local;
    gdkhost_hresult hr = GDKHOST_S_OK;

    if (!info) return GDKHOST_E_POINTER;
    if (!impl || impl->magic != FILE_MAGIC) return GDKHOST_E_INVALIDARG;
    memset(&local, 0, sizeof local);
    EnterCriticalSection(&impl->lock);
    if (impl->closed || impl->handle == INVALID_HANDLE_VALUE) {
        hr = GDKHOST_E_FAIL;
    } else if (!GetFileInformationByHandle(impl->handle, &local)) {
        hr = (gdkhost_hresult)HRESULT_FROM_WIN32(GetLastError());
    }
    LeaveCriticalSection(&impl->lock);
    if (hr >= 0) memcpy(info, &local, sizeof local);
    return hr;
}

static const gdkhost_IDStorageFileX_vtbl g_file_vtbl = {
    file_query_interface,
    file_add_ref,
    file_release,
    file_close,
    file_get_information
};

static int is_our_file(gdkhost_IDStorageFileX* object)
{
    file_impl* impl;
    if (!object || object->vtbl != &g_file_vtbl) return 0;
    impl = (file_impl*)object->impl;
    return impl && impl->magic == FILE_MAGIC;
}

/* ------------------------------------------------------------------ */
/* factory state (the factory object itself is defined below)          */
/* ------------------------------------------------------------------ */
typedef struct factory_impl {
    uint32_t magic;
    volatile LONG refs;
    uint32_t debug_flags;
    uint32_t staging_buffer_size;
    uint64_t cpu_affinity;    /* console SetCpuAffinity; 0 = no restriction */
} factory_impl;

static factory_impl g_factory_impl = { FACTORY_MAGIC, 1, 0u, 0u, 0u };

/* Configured staging-buffer size; 0 means "stage the whole request". */
static uint32_t factory_staging_size(void)
{
    return g_factory_impl.staging_buffer_size;
}

/* ------------------------------------------------------------------ */
/* GPU destinations: registered host resources + detile service        */
/* ------------------------------------------------------------------ */
/* The host has no ID3D12Device (CreateQueue refuses one), so a GPU
 * destination cannot name a real D3D12 resource.  It names a registered
 * CPU-visible shadow instead.  Nothing here dereferences a caller pointer
 * until it has been matched against the registry, so an arbitrary
 * ID3D12Resource* is refused rather than probed. */
#define GPU_RESOURCE_MAGIC 0x47505258u /* "GPRX" */

typedef struct gpu_resource {
    struct gpu_resource* next;
    uint32_t magic;
    gdkhost_dstorage_gpu_resource_desc desc;
} gpu_resource;

static SRWLOCK g_gpu_lock = SRWLOCK_INIT;
static gpu_resource* g_gpu_resources;
static uint32_t g_gpu_count;
static gdkhost_detile_service g_detile;

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_register_gpu_resource(
    const gdkhost_dstorage_gpu_resource_desc* desc, void** handle_out)
{
    gpu_resource* node;

    if (!handle_out) return GDKHOST_E_POINTER;
    *handle_out = NULL;
    if (!desc || !desc->base) return GDKHOST_E_INVALIDARG;
    if (desc->struct_size != (uint32_t)sizeof *desc) {
        return GDKHOST_E_INVALIDARG;
    }
    if (desc->version != 1u) return GDKHOST_E_INVALIDARG;
    if (desc->size == 0u) return GDKHOST_E_INVALIDARG;
    if (desc->tiling != GDKHOST_DSTORAGE_TILING_LINEAR &&
        desc->tiling != GDKHOST_DSTORAGE_TILING_XBOX) {
        return GDKHOST_E_INVALIDARG;
    }
    if (desc->tiling == GDKHOST_DSTORAGE_TILING_XBOX && desc->tile_mode == 0u) {
        gdkhost_log(1, "DStorage: a tiled GPU resource needs a non-zero "
                       "AddrLib swizzle mode; refusing the registration");
        return GDKHOST_E_INVALIDARG;
    }

    node = (gpu_resource*)calloc(1, sizeof *node);
    if (!node) return GDKHOST_E_OUTOFMEMORY;
    node->magic = GPU_RESOURCE_MAGIC;
    node->desc = *desc;
    if (node->desc.depth_or_slices == 0u) node->desc.depth_or_slices = 1u;

    AcquireSRWLockExclusive(&g_gpu_lock);
    node->next = g_gpu_resources;
    g_gpu_resources = node;
    g_gpu_count++;
    ReleaseSRWLockExclusive(&g_gpu_lock);

    *handle_out = node;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_unregister_gpu_resource(
    void* handle)
{
    gpu_resource** link;
    gpu_resource* found = NULL;

    if (!handle) return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&g_gpu_lock);
    for (link = &g_gpu_resources; *link; link = &(*link)->next) {
        if (*link == (gpu_resource*)handle) {
            found = *link;
            *link = found->next;
            g_gpu_count--;
            break;
        }
    }
    ReleaseSRWLockExclusive(&g_gpu_lock);
    if (!found) return GDKHOST_E_INVALIDARG;
    found->magic = 0u;
    free(found);
    return GDKHOST_S_OK;
}

uint32_t GDKHOST_CALL gdkhost_dstorage_gpu_resource_count(void)
{
    uint32_t count;

    AcquireSRWLockShared(&g_gpu_lock);
    count = g_gpu_count;
    ReleaseSRWLockShared(&g_gpu_lock);
    return count;
}

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_set_detile_service(
    const gdkhost_detile_service* service)
{
    AcquireSRWLockExclusive(&g_gpu_lock);
    if (service) {
        g_detile = *service;
    } else {
        memset(&g_detile, 0, sizeof g_detile);
    }
    ReleaseSRWLockExclusive(&g_gpu_lock);
    gdkhost_log(2, service && service->detile
                       ? "DStorage: detile service registered"
                       : "DStorage: detile service cleared");
    return GDKHOST_S_OK;
}

/* Registry lookup.  Returns NULL for any pointer that was never registered;
 * the pointer is compared, never dereferenced. */
static gpu_resource* gpu_resource_lookup(void* handle)
{
    gpu_resource* node;

    if (!handle) return NULL;
    AcquireSRWLockShared(&g_gpu_lock);
    for (node = g_gpu_resources; node; node = node->next) {
        if (node == (gpu_resource*)handle && node->magic == GPU_RESOURCE_MAGIC) {
            break;
        }
    }
    ReleaseSRWLockShared(&g_gpu_lock);
    return node;
}

/* Bytes a subresource occupies: rows * pitch when pitched, else tight. */
static gdkhost_hresult subresource_bytes(
    const gdkhost_dstorage_subresource* sub, uint32_t* out_row_bytes,
    uint32_t* out_rows, uint64_t* out_total)
{
    uint64_t row_blocks;
    uint64_t row_bytes;
    uint64_t rows;
    uint64_t pitch;

    if (!sub || !out_row_bytes || !out_rows || !out_total) {
        return GDKHOST_E_POINTER;
    }
    if (sub->width == 0u || sub->height == 0u) return GDKHOST_E_INVALIDARG;
    if (sub->bytes_per_block == 0u) return GDKHOST_E_INVALIDARG;
    if (sub->block_width == 0u) return GDKHOST_E_INVALIDARG;
    if (sub->block_height == 0u) return GDKHOST_E_INVALIDARG;

    row_blocks = ((uint64_t)sub->width + sub->block_width - 1u) /
                 sub->block_width;
    row_bytes = row_blocks * sub->bytes_per_block;
    rows = ((uint64_t)sub->height + sub->block_height - 1u) /
           sub->block_height;
    if (row_bytes == 0u || rows == 0u) return GDKHOST_E_INVALIDARG;
    if (row_bytes > 0xFFFFFFFFu || rows > 0xFFFFFFFFu) {
        return GDKHOST_E_INVALIDARG;
    }
    pitch = sub->row_pitch != 0u ? sub->row_pitch : row_bytes;
    if (pitch < row_bytes) return GDKHOST_E_INVALIDARG;
    if (rows != 0u && pitch > UINT64_MAX / rows) return GDKHOST_E_INVALIDARG;

    *out_row_bytes = (uint32_t)row_bytes;
    *out_rows = (uint32_t)rows;
    *out_total = pitch * rows;
    return GDKHOST_S_OK;
}

/* CopyBufferRegion: one contiguous destination range. */
static gdkhost_hresult gpu_copy_buffer_region(gpu_resource* resource,
                                              uint64_t offset,
                                              const uint8_t* data,
                                              uint32_t size)
{
    uint8_t* base = (uint8_t*)resource->desc.base;

    if (offset > resource->desc.size) return GDKHOST_E_INVALIDARG;
    if ((uint64_t)size > resource->desc.size - offset) {
        return GDKHOST_E_INVALIDARG;
    }
    memcpy(base + offset, data, size);
    STATS_ADD(gpu_copies, 1);
    return GDKHOST_S_OK;
}

/* CopyTextureRegion: `row_count` rows of `row_bytes` starting at `first_row`,
 * leaving the pitch padding alone, which is what a D3D12 CopyTextureRegion
 * does.  `data` holds the tight rows [first_row, first_row + row_count). */
static gdkhost_hresult gpu_copy_texture_region(gpu_resource* resource,
                                               uint64_t offset,
                                               const gdkhost_dstorage_subresource* sub,
                                               uint32_t first_row,
                                               uint32_t row_count,
                                               const uint8_t* data)
{
    uint32_t row_bytes = 0u;
    uint32_t rows = 0u;
    uint64_t total = 0u;
    uint64_t pitch;
    uint32_t row;
    uint8_t* base = (uint8_t*)resource->desc.base;
    gdkhost_hresult hr;

    hr = subresource_bytes(sub, &row_bytes, &rows, &total);
    if (hr < 0) return hr;
    if (row_count == 0u) return GDKHOST_E_INVALIDARG;
    if (first_row > rows || row_count > rows - first_row) {
        return GDKHOST_E_INVALIDARG;
    }
    if (offset > resource->desc.size) return GDKHOST_E_INVALIDARG;
    if (total > resource->desc.size - offset) return GDKHOST_E_INVALIDARG;

    pitch = sub->row_pitch != 0u ? sub->row_pitch : row_bytes;
    for (row = 0u; row < row_count; ++row) {
        memcpy(base + offset + (uint64_t)(first_row + row) * pitch,
               data + (uint64_t)row * row_bytes, row_bytes);
    }
    STATS_ADD(gpu_copies, 1);
    return GDKHOST_S_OK;
}

/* A tiled destination is written through the detile service, never linearly.
 * With no service registered the request is refused with a named reason. */
static gdkhost_hresult gpu_copy_tiled(gpu_resource* resource, uint64_t offset,
                                      const gdkhost_dstorage_subresource* sub,
                                      const uint8_t* data, uint32_t size)
{
    gdkhost_detile_service service;
    gdkhost_detile_desc desc;
    gdkhost_hresult hr;

    if (resource->desc.tiling != GDKHOST_DSTORAGE_TILING_XBOX) {
        return GDKHOST_E_INVALIDARG;
    }
    if (!sub) {
        gdkhost_log(1, "DStorage: a tiled destination needs a subresource "
                       "footprint; refusing");
        return GDKHOST_E_INVALIDARG;
    }
    AcquireSRWLockShared(&g_gpu_lock);
    service = g_detile;
    ReleaseSRWLockShared(&g_gpu_lock);
    if (!service.detile) {
        gdkhost_log(1, "DStorage: destination is Xbox-tiled and no detile "
                       "service is registered; refusing instead of writing "
                       "the surface as if it were linear");
        return GDKHOST_E_NOTIMPL;
    }
    if (offset > resource->desc.size) return GDKHOST_E_INVALIDARG;

    memset(&desc, 0, sizeof desc);
    desc.struct_size = (uint32_t)sizeof desc;
    desc.version = 1u;
    desc.direction = GDKHOST_DETILE_TO_TILED;
    desc.tile_mode = resource->desc.tile_mode;
    desc.bytes_per_block = sub->bytes_per_block;
    desc.block_width = sub->block_width;
    desc.block_height = sub->block_height;
    desc.width = sub->width;
    desc.height = sub->height;
    desc.depth_or_slices = resource->desc.depth_or_slices;
    desc.mip_level = sub->mip_level;
    desc.array_slice = sub->array_slice;
    desc.row_pitch = sub->row_pitch != 0u
                         ? sub->row_pitch
                         : (uint32_t)((((uint64_t)sub->width +
                                        sub->block_width - 1u) /
                                       sub->block_width) *
                                      sub->bytes_per_block);
    desc.destination_offset = offset;

    hr = service.detile(&desc, data, size, resource->desc.base,
                        resource->desc.size, service.user);
    if (hr < 0) return hr;
    STATS_ADD(detile_calls, 1);
    STATS_ADD(bytes_tiled, size);
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* queue                                                              */
/* ------------------------------------------------------------------ */
typedef struct dstorage_cmd {
    struct dstorage_cmd* next;
    /* 0 request, 1 status, 3 event.  Type 2 (signal) exists only in the PC
     * dstorage.h layout, which the console X2 queue does not expose. */
    uint32_t type;
    char name[GDKHOST_DSTORAGE_REQUEST_MAX_NAME];
    /* MULTIPLE_SUBRESOURCES points into the caller's array; the queue owns a
     * copy so a temporary descriptor is safe after EnqueueRequest returns. */
    gdkhost_dstorage_subresource* subresources;
    uint32_t subresource_count;
    /* Xbox X2 request extras (PAGE_DESTINATION bit 21, combined ZLIB+BCPACK). */
    int page_destination;
    uint64_t page_offset;
    uint32_t intermediate_size;
    uint8_t bc_format;
    uint8_t has_zlib;
    union {
        gdkhost_dstorage_request request;
        struct {
            gdkhost_IDStorageStatusArrayX* array;
            uint32_t index;
        } status;
        struct {
            HANDLE handle;
        } event;
    } u;
} dstorage_cmd;

typedef struct queue_impl {
    uint32_t magic;
    volatile LONG refs;
    CRITICAL_SECTION lock;
    HANDLE worker;
    DWORD worker_tid;
    HANDLE wake_event;
    HANDLE stop_event;
    HANDLE idle_event;
    HANDLE error_event;
    int closing;
    int is_xbox_x2;
    gdkhost_dstorage_queue_desc desc;
    char name[GDKHOST_DSTORAGE_REQUEST_MAX_NAME];
    dstorage_cmd* head;
    dstorage_cmd* tail;
    volatile LONG pending;
    uint32_t submitted;
    uint32_t completed;
    uint32_t failed;
    gdkhost_hresult segment_hr;
    gdkhost_dstorage_error_record record;
} queue_impl;

/* Release a queued command and anything it owns.  A status command also has
 * to complete its slot so a caller waiting on it is never left hanging. */
static void cmd_free(dstorage_cmd* command)
{
    if (!command) return;
    if (command->type == 1u && command->u.status.array) {
        status_set_complete(command->u.status.array, command->u.status.index,
                            GDKHOST_E_FAIL);
        command->u.status.array->vtbl->Release(command->u.status.array);
    }
    free(command->subresources);
    free(command);
}

static gdkhost_hresult queue_read_file(HANDLE handle, uint64_t offset,
                                       void* buffer, uint32_t size)
{
    OVERLAPPED overlapped;
    DWORD got = 0;

    memset(&overlapped, 0, sizeof overlapped);
    overlapped.Offset = (DWORD)(offset & 0xFFFFFFFFu);
    overlapped.OffsetHigh = (DWORD)(offset >> 32);
    if (!ReadFile(handle, buffer, size, &got, &overlapped)) {
        DWORD error = GetLastError();
        if (error != ERROR_IO_PENDING) {
            return (gdkhost_hresult)HRESULT_FROM_WIN32(error);
        }
        if (!GetOverlappedResult(handle, &overlapped, &got, TRUE)) {
            return (gdkhost_hresult)HRESULT_FROM_WIN32(GetLastError());
        }
    }
    if (got != size) return GDKHOST_E_FAIL;
    return GDKHOST_S_OK;
}

static gdkhost_hresult queue_fetch_source(queue_impl* queue,
                                          const gdkhost_dstorage_request* request,
                                          void* destination, uint32_t size)
{
    if (request->source.type == GDKHOST_DSTORAGE_SOURCE_MEMORY) {
        const void* source = request->source.u.memory.source;
        if (!source || request->source.u.memory.size < size) {
            return GDKHOST_E_INVALIDARG;
        }
        memcpy(destination, source, size);
        return GDKHOST_S_OK;
    }
    if (request->source.type == GDKHOST_DSTORAGE_SOURCE_FILE) {
        gdkhost_IDStorageFileX* file = (gdkhost_IDStorageFileX*)
            request->source.u.file.source;
        file_impl* impl;
        uint64_t offset = request->source.u.file.offset;
        gdkhost_hresult hr;

        if (!is_our_file(file)) return GDKHOST_E_INVALIDARG;
        if (request->source.u.file.size < size) return GDKHOST_E_INVALIDARG;
        if (offset > UINT64_MAX - size) return GDKHOST_E_INVALIDARG;
        impl = (file_impl*)file->impl;
        file->vtbl->AddRef(file);
        EnterCriticalSection(&impl->lock);
        if (impl->closed || impl->handle == INVALID_HANDLE_VALUE) {
            hr = GDKHOST_E_FAIL;
        } else {
            hr = queue_read_file(impl->handle, offset, destination, size);
        }
        LeaveCriticalSection(&impl->lock);
        file->vtbl->Release(file);
        (void)queue;
        return hr;
    }
    return GDKHOST_E_INVALIDARG;
}

/* ------------------------------------------------------------------ */
/* request execution                                                  */
/* ------------------------------------------------------------------ */
/* A resolved destination: either CPU memory (the Win32 path) or a registered
 * host resource with the exact byte ranges the request will touch. */
typedef struct request_target {
    gpu_resource* resource;      /* NULL for a CPU-memory destination */
    uint32_t kind;               /* GDKHOST_DSTORAGE_DESTINATION_* */
    uint64_t offset;             /* byte offset inside the resource */
    uint64_t bytes;              /* tight payload bytes the request needs */
    const gdkhost_dstorage_subresource* sub;   /* single subresource */
    const gdkhost_dstorage_subresource* subs;  /* multiple subresources */
    uint32_t sub_count;
} request_target;

/* Sum the tight (unpitched) bytes of `count` subresources and the placed
 * (pitched) bytes they occupy in the resource. */
static gdkhost_hresult subresources_extent(
    const gdkhost_dstorage_subresource* subs, uint32_t count,
    uint64_t* out_tight, uint64_t* out_placed)
{
    uint64_t tight = 0u;
    uint64_t placed = 0u;
    uint32_t i;

    if (!subs || count == 0u) return GDKHOST_E_INVALIDARG;
    for (i = 0u; i < count; ++i) {
        uint32_t row_bytes = 0u;
        uint32_t rows = 0u;
        uint64_t total = 0u;
        gdkhost_hresult hr = subresource_bytes(&subs[i], &row_bytes, &rows,
                                               &total);
        if (hr < 0) return hr;
        tight += (uint64_t)row_bytes * rows;
        placed += total;
        if (tight > 0xFFFFFFFFu) return GDKHOST_E_INVALIDARG;
    }
    *out_tight = tight;
    *out_placed = placed;
    return GDKHOST_S_OK;
}

static gdkhost_hresult queue_resolve_target(
    const gdkhost_dstorage_request* request, request_target* target)
{
    memset(target, 0, sizeof *target);
    target->kind = request->options.destination_type;
    if (request->destination.type != request->options.destination_type) {
        return GDKHOST_E_INVALIDARG;
    }

    if (target->kind == GDKHOST_DSTORAGE_DESTINATION_MEMORY) {
        gdkhost_dstorage_destination_memory memory =
            request->destination.u.memory;
        if (!memory.buffer || memory.size == 0u) return GDKHOST_E_INVALIDARG;
        target->bytes = memory.size;
        return GDKHOST_S_OK;
    }

    if (target->kind == GDKHOST_DSTORAGE_DESTINATION_TILES) {
        gdkhost_log(1, "DStorage: DSTORAGE_REQUEST_DESTINATION_TILES is not "
                       "modelled; refusing instead of guessing the tile map");
        return GDKHOST_E_NOTIMPL;
    }

    if (target->kind == GDKHOST_DSTORAGE_DESTINATION_BUFFER) {
        gdkhost_dstorage_destination_buffer buffer =
            request->destination.u.buffer;
        if (buffer.size == 0u) return GDKHOST_E_INVALIDARG;
        target->resource = gpu_resource_lookup(buffer.resource);
        if (!target->resource) {
            gdkhost_log(1, "DStorage: BUFFER destination names a resource that "
                           "is not registered with this host; refusing without "
                           "dereferencing it");
            return GDKHOST_E_NOTIMPL;
        }
        target->offset = buffer.offset;
        target->bytes = buffer.size;
        /* Validate the whole range up front so a staged upload can never
         * leave a partially written region before reporting the failure. */
        if (target->offset > target->resource->desc.size ||
            (uint64_t)buffer.size >
                target->resource->desc.size - target->offset) {
            return GDKHOST_E_INVALIDARG;
        }
        return GDKHOST_S_OK;
    }

    if (target->kind == GDKHOST_DSTORAGE_DESTINATION_TEXTURE_REGION) {
        gdkhost_dstorage_destination_texture_region texture =
            request->destination.u.texture;
        uint32_t row_bytes = 0u;
        uint32_t rows = 0u;
        uint64_t placed = 0u;
        gdkhost_hresult hr;

        target->resource = gpu_resource_lookup(texture.resource);
        if (!target->resource) {
            gdkhost_log(1, "DStorage: TEXTURE_REGION destination names a "
                           "resource that is not registered with this host; "
                           "refusing without dereferencing it");
            return GDKHOST_E_NOTIMPL;
        }
        hr = subresource_bytes(&texture.subresource, &row_bytes, &rows,
                               &placed);
        if (hr < 0) return hr;
        target->offset = texture.offset;
        /* `bytes` is the tight payload the request must supply; `size`, when
         * non-zero, may also cover the pitch padding and only has to be at
         * least as large. */
        target->bytes = (uint64_t)row_bytes * rows;
        if (texture.size != 0u && texture.size < target->bytes) {
            return GDKHOST_E_INVALIDARG;
        }
        target->sub = &request->destination.u.texture.subresource;
        if (target->offset > target->resource->desc.size ||
            placed > target->resource->desc.size - target->offset) {
            return GDKHOST_E_INVALIDARG;
        }
        return GDKHOST_S_OK;
    }

    if (target->kind == GDKHOST_DSTORAGE_DESTINATION_MULTIPLE_SUBRESOURCES) {
        gdkhost_dstorage_destination_multiple_subresources multi =
            request->destination.u.subresources;
        uint64_t tight = 0u;
        uint64_t placed = 0u;
        gdkhost_hresult hr;

        target->resource = gpu_resource_lookup(multi.resource);
        if (!target->resource) {
            gdkhost_log(1, "DStorage: MULTIPLE_SUBRESOURCES destination names "
                           "a resource that is not registered with this host; "
                           "refusing without dereferencing it");
            return GDKHOST_E_NOTIMPL;
        }
        if (!multi.subresources || multi.subresource_count == 0u) {
            return GDKHOST_E_INVALIDARG;
        }
        hr = subresources_extent(multi.subresources, multi.subresource_count,
                                 &tight, &placed);
        if (hr < 0) return hr;
        target->offset = multi.offset;
        target->bytes = tight;
        target->subs = multi.subresources;
        target->sub_count = multi.subresource_count;
        if (target->offset > target->resource->desc.size ||
            placed > target->resource->desc.size - target->offset) {
            return GDKHOST_E_INVALIDARG;
        }
        return GDKHOST_S_OK;
    }

    gdkhost_log(1, "DStorage: unknown destination type; refusing");
    return GDKHOST_E_INVALIDARG;
}

/* Lazy loader for VIctory's GPL-3.0-or-later BCPack decoder (bcpack_decode.dll). */
typedef int32_t (*fn_bcpack_decode_vic)(uint8_t bc_format, const uint8_t* src,
                                        size_t src_len, uint8_t* dst, size_t dst_len);
static volatile LONG g_bcpack_vic_init = 0;
static fn_bcpack_decode_vic g_bcpack_vic_fn = NULL;

static fn_bcpack_decode_vic xcrdapi_bcpack_fn(void)
{
    if (InterlockedCompareExchange(&g_bcpack_vic_init, 1, 0) == 0) {
        HMODULE mod = NULL;
        HMODULE self_mod = NULL;
        if (GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                               GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                               (LPCSTR)(const void*)&xcrdapi_bcpack_fn, &self_mod) && self_mod) {
            char path[MAX_PATH];
            DWORD n = GetModuleFileNameA(self_mod, path, MAX_PATH);
            if (n > 0 && n < MAX_PATH) {
                char* slash = strrchr(path, '\\');
                if (!slash) slash = strrchr(path, '/');
                if (slash && (size_t)(slash - path + 1) + 18u < sizeof(path)) {
                    strcpy(slash + 1, "bcpack_decode.dll");
                    mod = LoadLibraryA(path);
                }
            }
        }
        if (!mod) mod = LoadLibraryA("bcpack_decode.dll");
        if (mod) {
            g_bcpack_vic_fn = (fn_bcpack_decode_vic)(void*)GetProcAddress(
                mod, "gdkhost_bcpack_decode_vic");
        }
        InterlockedExchange(&g_bcpack_vic_init, 2);
    } else {
        while (InterlockedCompareExchange(&g_bcpack_vic_init, 2, 2) != 2) {
            SwitchToThread();
        }
    }
    return g_bcpack_vic_fn;
}

static gdkhost_hresult xcrdapi_bcpack_decode(uint8_t bc_format,
                                             const uint8_t* src, size_t src_len,
                                             uint8_t* dst, size_t dst_len,
                                             size_t* out_produced)
{
    fn_bcpack_decode_vic fn = xcrdapi_bcpack_fn();
    int32_t rc;
    static volatile LONG ok_log = 0;
    if (!fn) return GDKHOST_E_NOTIMPL;
    rc = fn(bc_format, src, src_len, dst, dst_len);
    if (rc == 0) {
        *out_produced = dst_len;
        if (InterlockedIncrement(&ok_log) <= 8) {
            fprintf(stderr, "DStorage BCPack OK #%ld: bc=%u src=%zu -> dst=%zu\n",
                    (long)ok_log, (unsigned)bc_format, src_len, dst_len);
            fflush(stderr);
        }
        return GDKHOST_S_OK;
    }
    return GDKHOST_E_INVALIDARG;
}

/* Fetch the source and apply the requested codec.  `decoded_capacity` is the
 * tight destination byte count and `bytes_per_block` the destination format's
 * BC block size (0 when the destination does not declare one).  On success
 * the caller owns *out_data. */
static gdkhost_hresult queue_materialize(queue_impl* queue,
                                         const dstorage_cmd* cmd,
                                         const gdkhost_dstorage_request* request,
                                         uint32_t source_size,
                                         uint32_t decoded_capacity,
                                         uint32_t bytes_per_block,
                                         uint8_t** out_data,
                                         size_t* out_size)
{
    uint8_t compression = request->options.compression_format;
    uint8_t* buffer;
    gdkhost_hresult hr;

    *out_data = NULL;
    *out_size = 0u;
    if (source_size == 0u) return GDKHOST_E_INVALIDARG;

    if (compression == GDKHOST_DSTORAGE_COMPRESSION_NONE && (!cmd || (!cmd->has_zlib && !cmd->bc_format))) {
        if (source_size > decoded_capacity) return GDKHOST_E_INVALIDARG;
        buffer = (uint8_t*)malloc(source_size);
        if (!buffer) return GDKHOST_E_OUTOFMEMORY;
        hr = queue_fetch_source(queue, request, buffer, source_size);
        if (hr < 0) {
            free(buffer);
            return hr;
        }
        STATS_ADD(bytes_read, source_size);
        *out_data = buffer;
        *out_size = source_size;
        return GDKHOST_S_OK;
    }

    if (compression == GDKHOST_DSTORAGE_COMPRESSION_GDEFLATE) {
        gdkhost_log(1, "DStorage: GDeflate is not implemented and no EXE has "
                       "requested it; refusing instead of guessing");
        return GDKHOST_E_NOTIMPL;
    }
    if (compression != GDKHOST_DSTORAGE_COMPRESSION_ZLIB &&
        compression != GDKHOST_DSTORAGE_COMPRESSION_BCPK &&
        (!cmd || (!cmd->has_zlib && !cmd->bc_format))) {
        gdkhost_log(1, "DStorage: compression format is not implemented "
                       "(custom range); refusing");
        return GDKHOST_E_NOTIMPL;
    }

    {
        uint8_t* compressed = (uint8_t*)malloc(source_size);
        uint8_t* stage = NULL;
        const uint8_t* bc_in = NULL;
        size_t bc_in_size = 0u;
        uint8_t* payload;
        size_t produced = 0u;
        size_t capacity = decoded_capacity;
        int do_zlib = (cmd && (cmd->has_zlib || cmd->bc_format))
                          ? (cmd->has_zlib != 0u)
                          : (compression == GDKHOST_DSTORAGE_COMPRESSION_ZLIB);
        int do_bcpk = (cmd && (cmd->has_zlib || cmd->bc_format))
                          ? (cmd->bc_format != 0u)
                          : (compression == GDKHOST_DSTORAGE_COMPRESSION_BCPK);

        if (!compressed) return GDKHOST_E_OUTOFMEMORY;
        hr = queue_fetch_source(queue, request, compressed, source_size);
        if (hr < 0) {
            free(compressed);
            return hr;
        }
        if (request->uncompressed_size != 0u) {
            if (request->uncompressed_size > decoded_capacity) {
                free(compressed);
                return GDKHOST_E_INVALIDARG;
            }
            capacity = request->uncompressed_size;
        }
        payload = (uint8_t*)malloc(capacity);
        if (!payload) {
            free(compressed);
            return GDKHOST_E_OUTOFMEMORY;
        }
        if (do_zlib && do_bcpk) {
            /* Console order: zlib inflate into intermediate buffer first, then BCPack. */
            size_t inter_cap = (cmd && cmd->intermediate_size) ? (size_t)cmd->intermediate_size : capacity;
            size_t inter_produced = 0u;
            stage = (uint8_t*)malloc(inter_cap);
            if (!stage) {
                free(payload);
                free(compressed);
                return GDKHOST_E_OUTOFMEMORY;
            }
            hr = gdkhost__zlib_inflate(compressed, source_size, stage, inter_cap, &inter_produced);
            if (hr >= 0) {
                bc_in = stage;
                bc_in_size = inter_produced;
                if (cmd && cmd->bc_format != 0u) {
                    hr = xcrdapi_bcpack_decode(cmd->bc_format, bc_in, bc_in_size,
                                               payload, capacity, &produced);
                } else {
                    hr = GDKHOST_E_NOTIMPL;
                }
                if (hr == GDKHOST_E_NOTIMPL) {
                    gdkhost_bcpack_report report;
                    uint32_t bpb = bytes_per_block;
                    if (!bpb && cmd && cmd->bc_format) {
                        bpb = (cmd->bc_format == 1u || cmd->bc_format == 4u) ? 8u : 16u;
                    }
                    memset(&report, 0, sizeof report);
                    hr = gdkhost__bcpack_unpack_report(
                        bc_in, bc_in_size, (uint32_t)capacity, bpb,
                        payload, capacity, &produced, &report);
                }
            }
            free(stage);
        } else if (do_zlib) {
            hr = gdkhost__zlib_inflate(compressed, source_size, payload,
                                       capacity, &produced);
            if (hr == GDKHOST_E_OUTOFMEMORY && capacity < 262144u) {
                /* Some Xbox X2 partial-page zlib requests pass destination_size < full
                 * decompressed chunk size; inflate into a 256 KiB scratch buffer and copy
                 * the requested prefix. */
                size_t scratch_cap = 262144u;
                uint8_t* scratch = (uint8_t*)malloc(scratch_cap);
                if (scratch) {
                    size_t scratch_prod = 0u;
                    gdkhost_hresult shr = gdkhost__zlib_inflate(
                        compressed, source_size, scratch, scratch_cap, &scratch_prod);
                    if (shr >= 0 && scratch_prod >= capacity) {
                        static volatile LONG trunc_log = 0;
                        memcpy(payload, scratch, capacity);
                        produced = capacity;
                        hr = GDKHOST_S_OK;
                        if (InterlockedIncrement(&trunc_log) <= 8) {
                            fprintf(stderr,
                                    "DStorage zlib prefix #%ld: ssz=%u inflated=%zu -> copied %zu\n",
                                    (long)trunc_log, source_size, scratch_prod, capacity);
                            fflush(stderr);
                        }
                    }
                    free(scratch);
                }
            }
        } else {
            if (cmd && cmd->bc_format != 0u) {
                hr = xcrdapi_bcpack_decode(cmd->bc_format, compressed, source_size,
                                           payload, capacity, &produced);
            } else {
                hr = GDKHOST_E_NOTIMPL;
            }
            if (hr == GDKHOST_E_NOTIMPL) {
                gdkhost_bcpack_report report;
                uint32_t bpb = bytes_per_block;
                if (!bpb && cmd && cmd->bc_format) {
                    bpb = (cmd->bc_format == 1u || cmd->bc_format == 4u) ? 8u : 16u;
                }
                memset(&report, 0, sizeof report);
                hr = gdkhost__bcpack_unpack_report(
                    compressed, source_size, (uint32_t)capacity, bpb,
                    payload, capacity, &produced, &report);
                if (hr < 0 && report.reason[0] != '\0') {
                    char line[320];
                    (void)snprintf(line, sizeof line,
                                   "DStorage: BCPack(bc=%u) refused: %s",
                                   (unsigned)(cmd ? cmd->bc_format : 0u), report.reason);
                    gdkhost_log(1, line);
                }
            }
        }
        free(compressed);
        if (hr < 0) {
            free(payload);
            return hr;
        }
        STATS_ADD(bytes_read, source_size);
        STATS_ADD(bytes_decompressed, produced);
        *out_data = payload;
        *out_size = produced;
        return GDKHOST_S_OK;
    }
}

/* Stage `size` bytes through a staging buffer of `staging_capacity` and copy
 * each slice into the destination.  For a texture the slices are row groups so
 * every CopyTextureRegion writes whole rows. */
static gdkhost_hresult queue_upload(gpu_resource* resource,
                                    const request_target* target,
                                    const uint8_t* data, size_t size)
{
    uint32_t staging_capacity;
    uint32_t minimum_slice = 1u;
    uint8_t* staging;
    gdkhost_hresult hr = GDKHOST_S_OK;

    if (size > 0xFFFFFFFFu) return GDKHOST_E_INVALIDARG;

    /* A texture slice must hold at least one whole row, otherwise the staged
     * group would overrun the staging buffer. */
    if (target->kind != GDKHOST_DSTORAGE_DESTINATION_BUFFER) {
        const gdkhost_dstorage_subresource* subs =
            target->sub_count != 0u ? target->subs : target->sub;
        uint32_t count = target->sub_count != 0u ? target->sub_count : 1u;
        uint32_t index;

        for (index = 0u; index < count; ++index) {
            uint32_t row_bytes = 0u;
            uint32_t rows = 0u;
            uint64_t placed = 0u;

            hr = subresource_bytes(&subs[index], &row_bytes, &rows, &placed);
            if (hr < 0) return hr;
            if (row_bytes > minimum_slice) minimum_slice = row_bytes;
        }
    }

    staging_capacity = (uint32_t)size;
    if (factory_staging_size() != 0u &&
        factory_staging_size() < staging_capacity) {
        staging_capacity = factory_staging_size();
    }
    if (staging_capacity < minimum_slice) staging_capacity = minimum_slice;
    staging = (uint8_t*)malloc(staging_capacity);
    if (!staging) return GDKHOST_E_OUTOFMEMORY;

    if (target->kind == GDKHOST_DSTORAGE_DESTINATION_BUFFER) {
        uint32_t done = 0u;

        if (resource->desc.tiling == GDKHOST_DSTORAGE_TILING_XBOX) {
            gdkhost_log(1, "DStorage: a tiled BUFFER destination has no "
                           "texture footprint, so the detile service cannot be "
                           "invoked; refusing");
            free(staging);
            return GDKHOST_E_NOTIMPL;
        }
        while (done < (uint32_t)size) {
            uint32_t slice = (uint32_t)size - done;
            if (slice > staging_capacity) slice = staging_capacity;
            memcpy(staging, data + done, slice);
            STATS_ADD(bytes_staged, slice);
            hr = gpu_copy_buffer_region(resource, target->offset + done,
                                        staging, slice);
            if (hr < 0) break;
            done += slice;
        }
    } else {
        const gdkhost_dstorage_subresource* subs =
            target->sub_count != 0u ? target->subs : target->sub;
        uint32_t count = target->sub_count != 0u ? target->sub_count : 1u;
        uint64_t offset = target->offset;
        size_t cursor = 0u;
        uint32_t index;

        for (index = 0u; index < count && hr >= 0; ++index) {
            uint32_t row_bytes = 0u;
            uint32_t rows = 0u;
            uint64_t placed = 0u;

            hr = subresource_bytes(&subs[index], &row_bytes, &rows, &placed);
            if (hr < 0) break;
            if (cursor + (size_t)row_bytes * rows > size) {
                hr = GDKHOST_E_INVALIDARG;
                break;
            }
            if (resource->desc.tiling == GDKHOST_DSTORAGE_TILING_XBOX) {
                /* Tiling is a whole-surface transform: hand the subresource to
                 * the detile service in one call. */
                hr = gpu_copy_tiled(resource, offset, &subs[index],
                                    data + cursor,
                                    row_bytes * rows);
            } else {
                uint32_t rows_per_slice = staging_capacity / row_bytes;
                uint32_t row = 0u;

                if (rows_per_slice == 0u) rows_per_slice = 1u;
                while (row < rows && hr >= 0) {
                    uint32_t group = rows - row;
                    uint32_t i;

                    if (group > rows_per_slice) group = rows_per_slice;
                    for (i = 0u; i < group; ++i) {
                        memcpy(staging + (size_t)i * row_bytes,
                               data + cursor + (size_t)(row + i) * row_bytes,
                               row_bytes);
                    }
                    STATS_ADD(bytes_staged, (uint64_t)group * row_bytes);
                    hr = gpu_copy_texture_region(resource, offset,
                                                 &subs[index], row, group,
                                                 staging);
                    row += group;
                }
            }
            cursor += (size_t)row_bytes * rows;
            offset += placed;
        }
    }

    free(staging);
    return hr;
}

static gdkhost_hresult queue_do_request(queue_impl* queue,
                                        const dstorage_cmd* command)
{
    const gdkhost_dstorage_request* request = command ? &command->u.request : NULL;
    request_target target;
    uint32_t source_size;
    uint32_t bytes_per_block = 0u;
    uint8_t* payload = NULL;
    size_t payload_size = 0u;
    gdkhost_hresult hr;

    if (!request) return GDKHOST_E_INVALIDARG;
    if (request->options.source_type > GDKHOST_DSTORAGE_SOURCE_MEMORY) {
        return GDKHOST_E_INVALIDARG;
    }
    /* The options block and the union must name the same source, exactly as
     * the destination is checked: a request whose two halves disagree is
     * refused instead of being served from the wrong source. */
    if (request->source.type != (uint64_t)request->options.source_type) {
        return GDKHOST_E_INVALIDARG;
    }
    hr = queue_resolve_target(request, &target);
    if (hr < 0) return hr;

    if (request->source.type == GDKHOST_DSTORAGE_SOURCE_MEMORY) {
        if (!request->source.u.memory.source) return GDKHOST_E_INVALIDARG;
        source_size = request->source.u.memory.size;
    } else if (request->source.type == GDKHOST_DSTORAGE_SOURCE_FILE) {
        source_size = request->source.u.file.size;
    } else {
        return GDKHOST_E_INVALIDARG;
    }
    if (source_size == 0u) return GDKHOST_E_INVALIDARG;
    if (target.bytes == 0u) return GDKHOST_E_INVALIDARG;
    if (target.bytes > 0xFFFFFFFFu) return GDKHOST_E_INVALIDARG;
    if (target.sub != NULL) bytes_per_block = target.sub->bytes_per_block;
    else if (target.sub_count != 0u) bytes_per_block = target.subs[0].bytes_per_block;

    hr = queue_materialize(queue, command, request, source_size,
                           (uint32_t)target.bytes, bytes_per_block, &payload,
                           &payload_size);
    if (hr < 0) return hr;

    if (target.resource == NULL) {
        if (payload_size > request->destination.u.memory.size) {
            free(payload);
            return GDKHOST_E_INVALIDARG;
        }
        if (command->page_destination) {
            /* Xbox X2 PAGE_DESTINATION (bit 21): buffer points to a PFN array. */
            if (!gdkhost_xmem_write_physical(
                    (const uintptr_t*)request->destination.u.memory.buffer,
                    command->page_offset, payload, payload_size)) {
                free(payload);
                return GDKHOST_E_INVALIDARG;
            }
        } else {
            memcpy(request->destination.u.memory.buffer, payload, payload_size);
        }
    } else {
        if (payload_size != (size_t)target.bytes) {
            /* A GPU region must be filled exactly; a short or long payload
             * would leave the surface undefined. */
            free(payload);
            gdkhost_log(1, "DStorage: the decoded payload does not match the "
                           "GPU destination extent; refusing");
            return GDKHOST_E_INVALIDARG;
        }
        hr = queue_upload(target.resource, &target, payload, payload_size);
        if (hr < 0) {
            free(payload);
            return hr;
        }
    }
    free(payload);
    STATS_ADD(bytes_written, payload_size);
    return GDKHOST_S_OK;
}

static void queue_record_failure(queue_impl* queue, gdkhost_hresult hr,
                                 uint32_t command_type)
{
    if (hr >= 0) return;
    /* Called from the worker and from the enqueue paths (caller thread), so
     * the record and the counters are updated under the queue lock that
     * RetrieveErrorRecord already takes. */
    EnterCriticalSection(&queue->lock);
    queue->failed++;
    queue->record.failure_count++;
    if (queue->record.first_failure >= 0) {
        queue->record.first_failure = hr;
        queue->record.command_type = command_type;
    }
    if (queue->segment_hr >= 0) queue->segment_hr = hr;
    LeaveCriticalSection(&queue->lock);
    if (queue->error_event) SetEvent(queue->error_event);
}

static void queue_process_cmd(queue_impl* queue, dstorage_cmd* command)
{
    switch (command->type) {
    case 0: {
        gdkhost_hresult hr = queue_do_request(queue, command);
        static volatile LONG req_done_log = 0;
        if (hr < 0 || InterlockedIncrement(&req_done_log) <= 5) {
            char line[192];
            snprintf(line, sizeof line, "DStorage queue_do_request -> 0x%08lX (comp=%u bc=%u z=%u p=%d src_type=%u dst_sz=%u)",
                     (unsigned long)hr, (unsigned)command->u.request.options.compression_format,
                     (unsigned)command->bc_format, (unsigned)command->has_zlib,
                     command->page_destination,
                     (unsigned)command->u.request.options.source_type,
                     (unsigned)command->u.request.destination.u.memory.size);
            gdkhost_log(2, line);
            if (hr < 0) {
                static volatile LONG fail_stderr_log = 0;
                if (InterlockedIncrement(&fail_stderr_log) <= 16) {
                    fprintf(stderr, "%s\n", line);
                    fflush(stderr);
                }
            }
        }
        STATS_ADD(requests_submitted, 1);
        if (hr < 0) {
            queue_record_failure(queue, hr, 0u);
        } else {
            EnterCriticalSection(&queue->lock);
            queue->completed++;
            LeaveCriticalSection(&queue->lock);
        }
        STATS_ADD(requests_completed, hr >= 0 ? 1u : 0u);
        STATS_ADD(requests_failed, hr < 0 ? 1u : 0u);
        if (hr < 0) {
            AcquireSRWLockExclusive(&g_stats_lock);
            g_stats.last_failure = (uint32_t)hr;
            ReleaseSRWLockExclusive(&g_stats_lock);
        }
        break;
    }
    case 1: {
        gdkhost_hresult segment;
        EnterCriticalSection(&queue->lock);
        segment = queue->segment_hr;
        queue->segment_hr = GDKHOST_S_OK;
        LeaveCriticalSection(&queue->lock);
        status_set_complete(command->u.status.array,
                            command->u.status.index, segment);
        command->u.status.array->vtbl->Release(command->u.status.array);
        /* cmd_free() must not complete or release it a second time. */
        command->u.status.array = NULL;
        break;
    }
    case 2:
        /* EnqueueSignal is not in the console X2 vtable, so nothing enqueues
         * this type.  If a command of it ever appears, the ID3D12Fence is a
         * GPU object the host has no way to write, so it is refused rather
         * than dereferenced. */
        queue_record_failure(queue, GDKHOST_E_NOTIMPL, 2u);
        break;
    case 3:
        if (command->u.event.handle) SetEvent(command->u.event.handle);
        break;
    default:
        break;
    }
}

typedef struct dstorage_batch_ctx {
    queue_impl* queue;
    dstorage_cmd** items;
    LONG count;
    volatile LONG next;
} dstorage_batch_ctx;

static DWORD WINAPI queue_batch_helper(void* param)
{
    dstorage_batch_ctx* ctx = (dstorage_batch_ctx*)param;
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    for (;;) {
        LONG i = InterlockedIncrement(&ctx->next) - 1;
        if (i >= ctx->count) break;
        queue_process_cmd(ctx->queue, ctx->items[i]);
        cmd_free(ctx->items[i]);
    }
    return 0;
}

static DWORD WINAPI queue_worker(void* parameter)
{
    queue_impl* queue = (queue_impl*)parameter;
    HANDLE waits[2];

    queue->worker_tid = GetCurrentThreadId();
    SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    if (g_factory_impl.cpu_affinity != 0u) {
        if (!SetThreadAffinityMask(GetCurrentThread(),
                                   (DWORD_PTR)g_factory_impl.cpu_affinity)) {
            gdkhost_log(1, "DStorage: the SetCpuAffinity mask is not available "
                           "to this process; the queue worker keeps its own");
        }
    }
    waits[0] = queue->wake_event;
    waits[1] = queue->stop_event;
    for (;;) {
        DWORD result = WaitForMultipleObjects(2, waits, FALSE, INFINITE);
        if (result != WAIT_OBJECT_0) break;
        for (;;) {
            dstorage_cmd* batch[256];
            LONG count = 0;
            dstorage_cmd* command;
            EnterCriticalSection(&queue->lock);
            command = queue->head;
            if (command && command->type == 0u) {
                while (command && command->type == 0u && count < 256) {
                    batch[count++] = command;
                    command = command->next;
                }
                queue->head = command;
                if (!queue->head) queue->tail = NULL;
                command = NULL;
            } else if (command) {
                queue->head = command->next;
                if (!queue->head) queue->tail = NULL;
            }
            LeaveCriticalSection(&queue->lock);
            if (count > 0) {
                if (count >= 8) {
                    dstorage_batch_ctx ctx;
                    HANDLE helpers[7];
                    int nh = 0, h;
                    ctx.queue = queue;
                    ctx.items = batch;
                    ctx.count = count;
                    ctx.next = 0;
                    for (h = 0; h < 7; ++h) {
                        HANDLE th = CreateThread(NULL, 0, queue_batch_helper, &ctx, 0, NULL);
                        if (th) helpers[nh++] = th;
                    }
                    queue_batch_helper(&ctx);
                    if (nh > 0) {
                        WaitForMultipleObjects((DWORD)nh, helpers, TRUE, INFINITE);
                        for (h = 0; h < nh; ++h) CloseHandle(helpers[h]);
                    }
                } else {
                    LONG i;
                    for (i = 0; i < count; ++i) {
                        queue_process_cmd(queue, batch[i]);
                        cmd_free(batch[i]);
                    }
                }
                if (InterlockedAdd(&queue->pending, -count) == 0) {
                    SetEvent(queue->idle_event);
                }
                continue;
            }
            if (!command) break;
            queue_process_cmd(queue, command);
            cmd_free(command);
            if (InterlockedDecrement(&queue->pending) == 0) {
                SetEvent(queue->idle_event);
            }
        }
    }
    queue->worker_tid = 0;
    return 0;
}

static void queue_destroy(gdkhost_IDStorageQueueX* object)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    dstorage_cmd* command;

    if (!queue) return;
    queue->magic = 0u;
    if (queue->stop_event) SetEvent(queue->stop_event);
    if (queue->worker && GetCurrentThreadId() != queue->worker_tid) {
        WaitForSingleObject(queue->worker, INFINITE);
    }
    if (queue->worker) CloseHandle(queue->worker);
    if (queue->wake_event) CloseHandle(queue->wake_event);
    if (queue->stop_event) CloseHandle(queue->stop_event);
    if (queue->idle_event) CloseHandle(queue->idle_event);
    if (queue->error_event) CloseHandle(queue->error_event);
    EnterCriticalSection(&queue->lock);
    command = queue->head;
    queue->head = NULL;
    queue->tail = NULL;
    LeaveCriticalSection(&queue->lock);
    while (command) {
        dstorage_cmd* next = command->next;
        cmd_free(command);
        command = next;
    }
    DeleteCriticalSection(&queue->lock);
    free(queue);
    object->impl = NULL;
}

static gdkhost_hresult GDKHOST_CALL queue_query_interface(
    gdkhost_IDStorageQueueX* object, const gdkhost_guid* riid, void** out)
{
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!object || !object->impl) return GDKHOST_E_INVALIDARG;
    if (!riid || guid_equal(riid, &gdkhost_iid_IDStorageQueue) ||
        guid_equal(riid, &k_iid_unknown)) {
        object->vtbl->AddRef(object);
        *out = object;
        return GDKHOST_S_OK;
    }
    return GDKHOST_E_NOINTERFACE;
}

static uint32_t GDKHOST_CALL queue_add_ref(gdkhost_IDStorageQueueX* object)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    if (!queue) return 0u;
    return (uint32_t)InterlockedIncrement(&queue->refs);
}

static uint32_t GDKHOST_CALL queue_release(gdkhost_IDStorageQueueX* object)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    LONG refs;
    if (!queue) return 0u;
    refs = InterlockedDecrement(&queue->refs);
    if (refs == 0) {
        queue_destroy(object);
        free(object);
        return 0u;
    }
    return (uint32_t)refs;
}

static void queue_append(queue_impl* queue, dstorage_cmd* command)
{
    EnterCriticalSection(&queue->lock);
    /* Reset the idle event while the command is still invisible to the
     * worker.  Resetting it after the link would let a worker that has
     * already drained the queue clear `pending` and then have the event
     * reset underneath it, so a waiter would sleep on an idle queue. */
    ResetEvent(queue->idle_event);
    if (queue->tail) queue->tail->next = command;
    else queue->head = command;
    queue->tail = command;
    InterlockedIncrement(&queue->pending);
    LeaveCriticalSection(&queue->lock);
}

static void GDKHOST_CALL queue_enqueue_request(
    gdkhost_IDStorageQueueX* object, const gdkhost_dstorage_request* request)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    dstorage_cmd* command;

    if (!queue || queue->magic != QUEUE_MAGIC) return;
    if (queue->closing) return;
    if (!request) {
        queue_record_failure(queue, GDKHOST_E_INVALIDARG, 0u);
        return;
    }
    command = (dstorage_cmd*)calloc(1, sizeof *command);
    if (!command) {
        queue_record_failure(queue, GDKHOST_E_OUTOFMEMORY, 0u);
        return;
    }
    command->type = 0u;
    if (queue->is_xbox_x2) {
        /* Xbox X2 DSTORAGE_REQUEST (0x48 bytes, verified from VIctory dstorage.rs):
         * +0x00 u64 options (bit 0 = ZLIB, bits 1..4 = BCPACK, bit 21 = PAGE_DEST, bit 22 = MEM_SRC)
         * +0x08 void* destination
         * +0x10 u64 page_offset
         * +0x18 u32 destination_size
         * +0x20 const void* source (IDStorageFileX* or memory ptr)
         * +0x28 u64 offset
         * +0x30 u32 source_size
         * +0x34 u32 intermediate_size
         * +0x38 u64 tag
         * +0x40 const char* name */
        const unsigned char* raw = (const unsigned char*)request;
        uint64_t opts = 0, page_off = 0, file_off = 0, tag = 0;
        void* dst_ptr = NULL;
        const void* src_ptr = NULL;
        const char* req_name = NULL;
        uint32_t dst_sz = 0, src_sz = 0, inter_sz = 0;
        static volatile LONG x2_req_log = 0;
        memcpy(&opts, raw + 0x00, 8);
        memcpy(&dst_ptr, raw + 0x08, 8);
        memcpy(&page_off, raw + 0x10, 8);
        memcpy(&dst_sz, raw + 0x18, 4);
        memcpy(&src_ptr, raw + 0x20, 8);
        memcpy(&file_off, raw + 0x28, 8);
        memcpy(&src_sz, raw + 0x30, 4);
        memcpy(&inter_sz, raw + 0x34, 4);
        memcpy(&tag, raw + 0x38, 8);
        memcpy(&req_name, raw + 0x40, 8);
        memset(&command->u.request, 0, sizeof command->u.request);
        command->has_zlib = (uint8_t)(opts & 1ull);
        command->bc_format = (uint8_t)((opts >> 1) & 0xFu);
        command->intermediate_size = inter_sz;
        command->page_destination = (opts & (1ull << 21)) != 0;
        command->page_offset = page_off & 0xFFFFull;
        if (command->bc_format != 0u)
            command->u.request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_BCPK;
        else if (command->has_zlib)
            command->u.request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_ZLIB;
        else
            command->u.request.options.compression_format = GDKHOST_DSTORAGE_COMPRESSION_NONE;
        if (command->bc_format != 0u || command->page_destination) {
            static volatile LONG special_stderr_log = 0;
            if (InterlockedIncrement(&special_stderr_log) <= 16) {
                fprintf(stderr,
                        "DStorage X2 special #%ld: opts=0x%llX z=%u bc=%u p=%d poff=0x%llX ssz=%u isz=%u dsz=%u dst=%p\n",
                        (long)special_stderr_log, (unsigned long long)opts,
                        (unsigned)command->has_zlib, (unsigned)command->bc_format,
                        command->page_destination, (unsigned long long)command->page_offset,
                        src_sz, inter_sz, dst_sz, dst_ptr);
                fflush(stderr);
            }
        }
        if (opts & (1ull << 22)) {
            command->u.request.options.source_type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
            command->u.request.source.type = GDKHOST_DSTORAGE_SOURCE_MEMORY;
            command->u.request.source.u.memory.source = src_ptr;
            command->u.request.source.u.memory.size = src_sz;
        } else {
            command->u.request.options.source_type = GDKHOST_DSTORAGE_SOURCE_FILE;
            command->u.request.source.type = GDKHOST_DSTORAGE_SOURCE_FILE;
            command->u.request.source.u.file.source = (void*)src_ptr;
            command->u.request.source.u.file.offset = file_off;
            command->u.request.source.u.file.size = src_sz;
        }
        command->u.request.options.destination_type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
        command->u.request.destination.type = GDKHOST_DSTORAGE_DESTINATION_MEMORY;
        command->u.request.destination.u.memory.buffer = dst_ptr;
        command->u.request.destination.u.memory.size = dst_sz;
        command->u.request.uncompressed_size = dst_sz;
        command->u.request.cancellation_tag = tag;
        if (req_name && (uintptr_t)req_name >= 0x10000u &&
            !IsBadStringPtrA(req_name, sizeof command->name)) {
            size_t length = strlen(req_name);
            if (length >= sizeof command->name) length = sizeof command->name - 1u;
            memcpy(command->name, req_name, length);
            command->name[length] = '\0';
            command->u.request.name = command->name;
        }
        if (InterlockedIncrement(&x2_req_log) <= 5 || (opts & ~1ull) != 0 || page_off != 0 || opts == 0 ||
            x2_req_log == 44 || x2_req_log == 51 || x2_req_log == 53 || x2_req_log == 528) {
            static volatile LONG odd_opts_log = 0;
            if (x2_req_log <= 5 || x2_req_log == 44 || x2_req_log == 51 || x2_req_log == 53 || x2_req_log == 528 ||
                InterlockedIncrement(&odd_opts_log) <= 20) {
                char line[224];
                snprintf(line, sizeof line,
                         "DStorage X2 EnqueueRequest #%ld: opts=0x%llX poff=0x%llX src=%p off=0x%llX ssz=%u dst=%p dsz=%u name=%s",
                         (long)x2_req_log, (unsigned long long)opts, (unsigned long long)page_off,
                         src_ptr, (unsigned long long)file_off,
                         src_sz, dst_ptr, dst_sz,
                         command->u.request.name ? command->u.request.name : "(null)");
                gdkhost_log(2, line);
            }
        }
        queue_append(queue, command);
        return;
    }
    command->u.request = *request;
    if (request->options.destination_type ==
            GDKHOST_DSTORAGE_DESTINATION_MULTIPLE_SUBRESOURCES &&
        request->destination.u.subresources.subresources != NULL &&
        request->destination.u.subresources.subresource_count != 0u) {
        const gdkhost_dstorage_subresource* source =
            request->destination.u.subresources.subresources;
        size_t count = request->destination.u.subresources.subresource_count;

        command->subresources =
            (gdkhost_dstorage_subresource*)malloc(count * sizeof *source);
        if (!command->subresources) {
            free(command);
            queue_record_failure(queue, GDKHOST_E_OUTOFMEMORY, 0u);
            return;
        }
        memcpy(command->subresources, source, count * sizeof *source);
        command->subresource_count = (uint32_t)count;
        command->u.request.destination.u.subresources.subresources =
            command->subresources;
    }
    if (request->name && (uintptr_t)request->name >= 0x10000u &&
        !IsBadStringPtrA(request->name, sizeof command->name)) {
        size_t length = strlen(request->name);
        if (length >= sizeof command->name) {
            length = sizeof command->name - 1u;
        }
        memcpy(command->name, request->name, length);
        command->name[length] = '\0';
        command->u.request.name = command->name;
    } else {
        command->u.request.name = NULL;
    }
    queue_append(queue, command);
}

static void GDKHOST_CALL queue_enqueue_status(
    gdkhost_IDStorageQueueX* object, gdkhost_IDStorageStatusArrayX* status,
    uint32_t index)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    dstorage_cmd* command;

    if (!queue || queue->magic != QUEUE_MAGIC) return;
    if (queue->closing) return;
    if (!status || !status->impl) {
        queue_record_failure(queue, GDKHOST_E_INVALIDARG, 1u);
        return;
    }
    /* A status index outside the array would be recorded as a command whose
     * slot can never be completed, so a caller polling IsComplete() would
     * wait forever.  Refuse it here instead of queueing a no-op. */
    {
        status_impl* array = (status_impl*)status->impl;
        if (array->magic != STATUS_MAGIC || index >= array->capacity) {
            queue_record_failure(queue, GDKHOST_E_INVALIDARG, 1u);
            return;
        }
    }
    command = (dstorage_cmd*)calloc(1, sizeof *command);
    if (!command) {
        queue_record_failure(queue, GDKHOST_E_OUTOFMEMORY, 1u);
        return;
    }
    status_set_pending(status, index);
    command->type = 1u;
    command->u.status.array = status;
    command->u.status.index = index;
    status->vtbl->AddRef(status);
    queue_append(queue, command);
}

static void GDKHOST_CALL queue_enqueue_event(
    gdkhost_IDStorageQueueX* object, void* event_handle)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    dstorage_cmd* command;

    if (!queue || queue->magic != QUEUE_MAGIC) return;
    if (queue->closing) return;
    if (!event_handle) {
        queue_record_failure(queue, GDKHOST_E_INVALIDARG, 3u);
        return;
    }
    command = (dstorage_cmd*)calloc(1, sizeof *command);
    if (!command) {
        queue_record_failure(queue, GDKHOST_E_OUTOFMEMORY, 3u);
        return;
    }
    command->type = 3u;
    command->u.event.handle = (HANDLE)event_handle;
    queue_append(queue, command);
}

static void GDKHOST_CALL queue_submit(gdkhost_IDStorageQueueX* object)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    static volatile LONG sub_log = 0;
    if (!queue || queue->magic != QUEUE_MAGIC || queue->closing) return;
    if (InterlockedIncrement(&sub_log) <= 5) {
        char line[96];
        snprintf(line, sizeof line, "DStorage Submit(pending=%ld)", (long)queue->pending);
        gdkhost_log(2, line);
    }
    if (queue->pending == 0) {
        SetEvent(queue->idle_event);
        return;
    }
    SetEvent(queue->wake_event);
}

static void GDKHOST_CALL queue_close(gdkhost_IDStorageQueueX* object)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    dstorage_cmd* command;
    int on_worker;

    if (!queue || queue->magic != QUEUE_MAGIC) return;
    EnterCriticalSection(&queue->lock);
    if (queue->closing) {
        LeaveCriticalSection(&queue->lock);
        return;
    }
    queue->closing = 1;
    on_worker = queue->worker_tid != 0 &&
                GetCurrentThreadId() == queue->worker_tid;
    LeaveCriticalSection(&queue->lock);
    if (queue->stop_event) SetEvent(queue->stop_event);
    if (queue->worker && !on_worker) {
        WaitForSingleObject(queue->worker, INFINITE);
    }
    EnterCriticalSection(&queue->lock);
    command = queue->head;
    queue->head = NULL;
    queue->tail = NULL;
    LeaveCriticalSection(&queue->lock);
    while (command) {
        dstorage_cmd* next = command->next;
        /* A submitted request is executed, never dropped: Close() can win the
         * race against the worker's wake, and a discarded request is an
         * invisible texture.  A Close() from inside the worker keeps the old
         * discard behaviour because the worker cannot run a command for
         * itself. */
        if (!on_worker) queue_process_cmd(queue, command);
        cmd_free(command);
        if (InterlockedDecrement(&queue->pending) == 0) {
            SetEvent(queue->idle_event);
        }
        command = next;
    }
    InterlockedExchange(&queue->pending, 0);
    SetEvent(queue->idle_event);
}

static void* GDKHOST_CALL queue_get_error_event(
    gdkhost_IDStorageQueueX* object)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    if (!queue || queue->magic != QUEUE_MAGIC) return NULL;
    return queue->error_event;
}

static void GDKHOST_CALL queue_retrieve_error(
    gdkhost_IDStorageQueueX* object, gdkhost_dstorage_error_record* record)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    if (!record) return;
    memset(record, 0, sizeof *record);
    if (!queue || queue->magic != QUEUE_MAGIC) return;
    EnterCriticalSection(&queue->lock);
    *record = queue->record;
    queue->record.failure_count = 0u;
    queue->record.first_failure = GDKHOST_S_OK;
    queue->record.command_type = 0u;
    LeaveCriticalSection(&queue->lock);
}

static void GDKHOST_CALL queue_query(
    gdkhost_IDStorageQueueX* object, gdkhost_dstorage_queue_info* info)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    uint32_t pending;
    if (!info) return;
    memset(info, 0, sizeof *info);
    if (!queue || queue->magic != QUEUE_MAGIC) return;
    pending = (uint32_t)queue->pending;
    info->desc = queue->desc;
    info->empty_slot_count = (uint16_t)(pending < queue->desc.capacity
                                            ? queue->desc.capacity - pending
                                            : 0u);
    info->request_count_until_auto_submit =
        (uint16_t)(queue->desc.capacity / 2u > pending
                       ? queue->desc.capacity / 2u - pending
                       : 0u);
}

static void GDKHOST_CALL queue_cancel_with_tag(
    gdkhost_IDStorageQueueX* object, uint64_t mask, uint64_t value)
{
    queue_impl* queue = object ? (queue_impl*)object->impl : NULL;
    dstorage_cmd* command;
    dstorage_cmd* kept_head = NULL;
    dstorage_cmd* kept_tail = NULL;
    uint32_t cancelled = 0u;

    if (!queue || queue->magic != QUEUE_MAGIC) return;
    EnterCriticalSection(&queue->lock);
    command = queue->head;
    queue->head = NULL;
    queue->tail = NULL;
    while (command) {
        dstorage_cmd* next = command->next;
        command->next = NULL;
        if (command->type == 0u &&
            (command->u.request.cancellation_tag & mask) == value) {
            /* The request has not been executed yet: drop it. */
            cmd_free(command);
            cancelled++;
        } else {
            if (kept_tail) kept_tail->next = command;
            else kept_head = command;
            kept_tail = command;
        }
        command = next;
    }
    queue->head = kept_head;
    queue->tail = kept_tail;
    LeaveCriticalSection(&queue->lock);
    if (cancelled != 0u) {
        InterlockedExchangeAdd(&queue->pending, -(LONG)cancelled);
        if (queue->pending == 0) SetEvent(queue->idle_event);
    }
}

static const gdkhost_IDStorageQueueX_vtbl g_queue_vtbl = {
    queue_query_interface,   /* +0x00 */
    queue_add_ref,           /* +0x08 */
    queue_release,           /* +0x10 */
    queue_enqueue_request,   /* +0x18 */
    queue_enqueue_status,    /* +0x20 */
    queue_enqueue_event,     /* +0x28 EnqueueSetEvent (console X2: no EnqueueSignal) */
    queue_submit,            /* +0x30 */
    queue_cancel_with_tag,   /* +0x38 */
    queue_close,             /* +0x40 */
    queue_get_error_event,   /* +0x48 */
    queue_retrieve_error,    /* +0x50 */
    queue_query              /* +0x58 */
};

/* ------------------------------------------------------------------ */
/* factory                                                            */
/* ------------------------------------------------------------------ */
static gdkhost_IDStorageFactoryX g_factory = { NULL, NULL };

static gdkhost_hresult GDKHOST_CALL factory_query_interface(
    gdkhost_IDStorageFactoryX* object, const gdkhost_guid* riid, void** out)
{
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!object || !object->impl) return GDKHOST_E_INVALIDARG;
    if (!riid || guid_equal(riid, &gdkhost_iid_IDStorageFactory) ||
        guid_equal(riid, &k_iid_unknown) || guid_equal(riid, &k_iid_factory_x2)) {
        object->vtbl->AddRef(object);
        *out = object;
        return GDKHOST_S_OK;
    }
    return GDKHOST_E_NOINTERFACE;
}

static uint32_t GDKHOST_CALL factory_add_ref(
    gdkhost_IDStorageFactoryX* object)
{
    factory_impl* impl = object ? (factory_impl*)object->impl : NULL;
    if (!impl) return 0u;
    return (uint32_t)InterlockedIncrement(&impl->refs);
}

static uint32_t GDKHOST_CALL factory_release(
    gdkhost_IDStorageFactoryX* object)
{
    factory_impl* impl = object ? (factory_impl*)object->impl : NULL;
    LONG refs;
    if (!impl) return 0u;
    refs = InterlockedDecrement(&impl->refs);
    if (refs <= 0) {
        /* The factory is a process-lifetime singleton. */
        InterlockedExchange(&impl->refs, 1);
        return 1u;
    }
    return (uint32_t)refs;
}

static gdkhost_hresult GDKHOST_CALL factory_create_queue(
    gdkhost_IDStorageFactoryX* object,
    const gdkhost_dstorage_queue_desc* desc, const gdkhost_guid* riid,
    void** out)
{
    gdkhost_IDStorageQueueX* queue;
    queue_impl* impl;
    uint16_t capacity;

    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!object || !object->impl ||
        ((factory_impl*)object->impl)->magic != FACTORY_MAGIC) {
        return GDKHOST_E_INVALIDARG;
    }
    if (!desc) return GDKHOST_E_INVALIDARG;
    if (desc->source_type > GDKHOST_DSTORAGE_SOURCE_MEMORY) {
        return GDKHOST_E_INVALIDARG;
    }
    if (desc->device) {
        gdkhost_log(2, "DStorage: accepting non-NULL ID3D12Device on CPU-memory host queue");
    }
    if (riid && !guid_equal(riid, &gdkhost_iid_IDStorageQueue) &&
        !guid_equal(riid, &k_iid_unknown)) {
        char line[160];
        snprintf(line, sizeof line,
                 "DStorage CreateQueue: accepting console IID %08lX-%04X-%04X",
                 (unsigned long)riid->data1, riid->data2, riid->data3);
        gdkhost_log(2, line);
    }
    capacity = desc->capacity;
    {
        char line[160];
        snprintf(line, sizeof line,
                 "DStorage CreateQueue: capacity %lu source %u priority %u riid %s",
                 (unsigned long)capacity, (unsigned)desc->source_type,
                 (unsigned)desc->priority,
                 riid ? "set" : "null");
        gdkhost_log(2, line);
    }
    if (capacity < GDKHOST_DSTORAGE_MIN_QUEUE_CAPACITY)
        capacity = GDKHOST_DSTORAGE_MIN_QUEUE_CAPACITY;
    if (capacity > GDKHOST_DSTORAGE_MAX_QUEUE_CAPACITY)
        capacity = GDKHOST_DSTORAGE_MAX_QUEUE_CAPACITY;

    queue = (gdkhost_IDStorageQueueX*)calloc(1, sizeof *queue);
    impl = (queue_impl*)calloc(1, sizeof *impl);
    if (!queue || !impl) {
        free(queue);
        free(impl);
        return GDKHOST_E_OUTOFMEMORY;
    }
    impl->magic = QUEUE_MAGIC;
    impl->refs = 1;
    queue->vtbl = &g_queue_vtbl;
    queue->impl = impl;
    impl->desc = *desc;
    impl->desc.capacity = capacity;
    impl->desc.device = NULL;
    if (desc->name && (uintptr_t)desc->name >= 0x10000u &&
        !IsBadStringPtrA(desc->name, sizeof impl->name)) {
        size_t length = strlen(desc->name);
        if (length >= sizeof impl->name) length = sizeof impl->name - 1u;
        memcpy(impl->name, desc->name, length);
        impl->name[length] = '\0';
        impl->desc.name = impl->name;
    } else {
        impl->desc.name = NULL;
    }
    impl->segment_hr = GDKHOST_S_OK;
    impl->record.first_failure = GDKHOST_S_OK;
    InitializeCriticalSection(&impl->lock);
    impl->wake_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    impl->stop_event = CreateEventW(NULL, FALSE, FALSE, NULL);
    impl->idle_event = CreateEventW(NULL, TRUE, TRUE, NULL);
    impl->error_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!impl->wake_event || !impl->stop_event || !impl->idle_event ||
        !impl->error_event) {
        queue_destroy(queue);
        free(queue);
        return GDKHOST_E_OUTOFMEMORY;
    }
    impl->worker = CreateThread(NULL, 0, queue_worker, impl, 0, NULL);
    if (!impl->worker) {
        queue_destroy(queue);
        free(queue);
        return GDKHOST_E_OUTOFMEMORY;
    }
    *out = queue;
    STATS_ADD(queues_created, 1);
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL factory_open_file(
    gdkhost_IDStorageFactoryX* object, const wchar_t* path,
    const gdkhost_guid* riid, void** out)
{
    gdkhost_IDStorageFileX* file;
    file_impl* impl;
    HANDLE handle;
    wchar_t mapped[MAX_PATH * 2];

    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!object || !object->impl ||
        ((factory_impl*)object->impl)->magic != FACTORY_MAGIC) {
        return GDKHOST_E_INVALIDARG;
    }
    if (!path || !path[0]) return GDKHOST_E_INVALIDARG;
    if (riid && !guid_equal(riid, &gdkhost_iid_IDStorageFile) &&
        !guid_equal(riid, &k_iid_file_x) &&
        !guid_equal(riid, &k_iid_unknown)) {
        return GDKHOST_E_NOINTERFACE;
    }
    if (g_path_mapper && g_path_mapper(path, mapped, sizeof mapped / sizeof mapped[0]))
        path = mapped;
    handle = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL,
                         OPEN_EXISTING,
                         FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED |
                             FILE_FLAG_SEQUENTIAL_SCAN,
                         NULL);
    if (handle == INVALID_HANDLE_VALUE) {
        return (gdkhost_hresult)HRESULT_FROM_WIN32(GetLastError());
    }
    file = (gdkhost_IDStorageFileX*)calloc(1, sizeof *file);
    impl = (file_impl*)calloc(1, sizeof *impl);
    if (!file || !impl) {
        free(file);
        free(impl);
        CloseHandle(handle);
        return GDKHOST_E_OUTOFMEMORY;
    }
    impl->magic = FILE_MAGIC;
    impl->refs = 1;
    impl->handle = handle;
    InitializeCriticalSection(&impl->lock);
    file->vtbl = &g_file_vtbl;
    file->impl = impl;
    *out = file;
    STATS_ADD(files_opened, 1);
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL factory_create_status_array(
    gdkhost_IDStorageFactoryX* object, uint32_t capacity, const char* name,
    const gdkhost_guid* riid, void** out)
{
    gdkhost_IDStorageStatusArrayX* status;
    status_impl* impl;

    (void)name;
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!object || !object->impl ||
        ((factory_impl*)object->impl)->magic != FACTORY_MAGIC) {
        return GDKHOST_E_INVALIDARG;
    }
    if (capacity == 0u || capacity > 0x100000u) return GDKHOST_E_INVALIDARG;
    if (riid && !guid_equal(riid, &gdkhost_iid_IDStorageStatusArray) &&
        !guid_equal(riid, &k_iid_unknown)) {
        char line[160];
        snprintf(line, sizeof line,
                 "DStorage CreateStatusArray: accepting console IID %08lX-%04X-%04X",
                 (unsigned long)riid->data1, riid->data2, riid->data3);
        gdkhost_log(2, line);
    }
    status = (gdkhost_IDStorageStatusArrayX*)calloc(1, sizeof *status);
    impl = (status_impl*)calloc(1, sizeof *impl);
    if (!status || !impl) {
        free(status);
        free(impl);
        return GDKHOST_E_OUTOFMEMORY;
    }
    impl->entries = (status_entry*)calloc(capacity, sizeof *impl->entries);
    if (!impl->entries) {
        free(status);
        free(impl);
        return GDKHOST_E_OUTOFMEMORY;
    }
    impl->magic = STATUS_MAGIC;
    impl->refs = 1;
    impl->capacity = capacity;
    InitializeCriticalSection(&impl->lock);
    status->vtbl = &g_status_vtbl;
    status->impl = impl;
    *out = status;
    STATS_ADD(status_arrays_created, 1);
    return GDKHOST_S_OK;
}

static void GDKHOST_CALL factory_set_debug_flags(
    gdkhost_IDStorageFactoryX* object, uint32_t flags)
{
    factory_impl* impl = object ? (factory_impl*)object->impl : NULL;
    if (!impl || impl->magic != FACTORY_MAGIC) return;
    impl->debug_flags = flags;
}

static gdkhost_hresult GDKHOST_CALL factory_set_staging_buffer_size(
    gdkhost_IDStorageFactoryX* object, uint32_t size)
{
    factory_impl* impl = object ? (factory_impl*)object->impl : NULL;
    char line[96];
    if (!impl || impl->magic != FACTORY_MAGIC) return GDKHOST_E_INVALIDARG;
    impl->staging_buffer_size = size;
    snprintf(line, sizeof line, "DStorage SetStagingBufferSize(0x%lX)",
             (unsigned long)size);
    gdkhost_log(2, line);
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL factory_set_cpu_affinity(
    gdkhost_IDStorageFactoryX* object, uint64_t affinity)
{
    factory_impl* impl = object ? (factory_impl*)object->impl : NULL;
    char line[96];
    if (!impl || impl->magic != FACTORY_MAGIC) return GDKHOST_E_INVALIDARG;
    /* Recorded, not refused: the queue worker applies the console affinity
     * mask to itself when it starts.  An empty mask means "no restriction",
     * which is what the host already does. */
    impl->cpu_affinity = affinity;
    snprintf(line, sizeof line, "DStorage SetCpuAffinity(0x%llX)",
             (unsigned long long)affinity);
    gdkhost_log(2, line);
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL factory_create_queue2(
    gdkhost_IDStorageFactoryX* object,
    const gdkhost_dstorage_queue_desc* desc, const gdkhost_guid* riid,
    void** out)
{
    /* Xbox X2 QueueDesc (verified from VIctory dstorage.rs):
     * +0x00 u64 source_type
     * +0x08 u16 capacity
     * +0x0A i8  priority
     * +0x10 const char* name
     * +0x18 u64 unknown */
    gdkhost_dstorage_queue_desc translated;
    gdkhost_hresult hr;
    gdkhost_log(2, "DStorage CreateQueue2 (X2 slot 10)");
    if (!desc) return GDKHOST_E_INVALIDARG;
    memset(&translated, 0, sizeof translated);
    {
        const unsigned char* raw = (const unsigned char*)desc;
        uint64_t src_type = 0;
        uint16_t cap = 0;
        int8_t prio = 0;
        const char* qname = NULL;
        memcpy(&src_type, raw + 0x00, 8);
        memcpy(&cap, raw + 0x08, 2);
        memcpy(&prio, raw + 0x0A, 1);
        memcpy(&qname, raw + 0x10, 8);
        translated.source_type = (uint32_t)src_type;
        translated.capacity = cap;
        translated.priority = prio;
        translated.name = qname;
        translated.device = NULL;
    }
    hr = factory_create_queue(object, &translated, riid, out);
    if (hr >= 0 && out && *out) {
        gdkhost_IDStorageQueueX* q = (gdkhost_IDStorageQueueX*)*out;
        if (q->impl) ((queue_impl*)q->impl)->is_xbox_x2 = 1;
    }
    return hr;
}

/* Console (X2) factory layout.  The title reaches SetStagingBufferSize at
 * +0x40 and CreateQueue2 at +0x50. */
static const gdkhost_IDStorageFactoryX_vtbl g_factory_vtbl = {
    factory_query_interface,      /* +0x00 */
    factory_add_ref,              /* +0x08 */
    factory_release,              /* +0x10 */
    factory_create_queue,         /* +0x18 */
    factory_open_file,            /* +0x20 */
    factory_create_status_array,  /* +0x28 */
    factory_set_cpu_affinity,     /* +0x30 (console only) */
    factory_set_debug_flags,      /* +0x38 */
    factory_set_staging_buffer_size, /* +0x40 */
    factory_set_staging_buffer_size, /* +0x48 X1 slot (benign) */
    factory_create_queue2         /* +0x50 X2 CreateQueue2 */
};

/* ------------------------------------------------------------------ */
/* public entry points                                                */
/* ------------------------------------------------------------------ */
gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_get_factory(
    const gdkhost_guid* riid, void** out)
{
    if (!out) return GDKHOST_E_POINTER;
    if (!writable_pointer(out, sizeof *out)) return GDKHOST_E_POINTER;

    if (!g_factory.vtbl) {
        g_factory.vtbl = &g_factory_vtbl;
        g_factory.impl = &g_factory_impl;
    }
    g_factory_impl.magic = FACTORY_MAGIC;

    if (!riid) {
        gdkhost_log(1, "DStorageGetFactory: NULL REFIID; returning the host "
                       "factory instead of NULL");
    } else if (!guid_equal(riid, &gdkhost_iid_IDStorageFactory) &&
               !guid_equal(riid, &k_iid_unknown) &&
               !guid_equal(riid, &k_iid_factory_x2)) {
        char line[192];
        (void)snprintf(line, sizeof line,
                       "DStorageGetFactory: unknown IID "
                       "%08lX-%04X-%04X; returning the host factory instead "
                       "of NULL",
                       (unsigned long)riid->data1, riid->data2, riid->data3);
        gdkhost_log(1, line);
        STATS_ADD(unknown_iids, 1);
    }

    g_factory.vtbl->AddRef(&g_factory);
    *out = &g_factory;
    STATS_ADD(factories, 1);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_factory_create_queue(
    gdkhost_IDStorageFactoryX* factory,
    const gdkhost_dstorage_queue_desc* desc, const gdkhost_guid* riid,
    void** out)
{
    if (!factory || !factory->vtbl) return GDKHOST_E_INVALIDARG;
    return factory->vtbl->CreateQueue(factory, desc, riid, out);
}

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_factory_open_file(
    gdkhost_IDStorageFactoryX* factory, const wchar_t* path,
    const gdkhost_guid* riid, void** out)
{
    if (!factory || !factory->vtbl) return GDKHOST_E_INVALIDARG;
    return factory->vtbl->OpenFile(factory, path, riid, out);
}

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_factory_create_status_array(
    gdkhost_IDStorageFactoryX* factory, uint32_t capacity, const char* name,
    const gdkhost_guid* riid, void** out)
{
    if (!factory || !factory->vtbl) return GDKHOST_E_INVALIDARG;
    return factory->vtbl->CreateStatusArray(factory, capacity, name, riid,
                                            out);
}

void GDKHOST_CALL gdkhost_dstorage_queue_enqueue_request(
    gdkhost_IDStorageQueueX* queue, const gdkhost_dstorage_request* request)
{
    if (queue && queue->vtbl) queue->vtbl->EnqueueRequest(queue, request);
}

void GDKHOST_CALL gdkhost_dstorage_queue_enqueue_status(
    gdkhost_IDStorageQueueX* queue, gdkhost_IDStorageStatusArrayX* status,
    uint32_t index)
{
    if (queue && queue->vtbl) queue->vtbl->EnqueueStatus(queue, status, index);
}

void GDKHOST_CALL gdkhost_dstorage_queue_enqueue_event(
    gdkhost_IDStorageQueueX* queue, void* event_handle)
{
    if (queue && queue->vtbl) queue->vtbl->EnqueueSetEvent(queue, event_handle);
}

void GDKHOST_CALL gdkhost_dstorage_queue_submit(
    gdkhost_IDStorageQueueX* queue)
{
    if (queue && queue->vtbl) queue->vtbl->Submit(queue);
}

void GDKHOST_CALL gdkhost_dstorage_queue_close(
    gdkhost_IDStorageQueueX* queue)
{
    if (queue && queue->vtbl) queue->vtbl->Close(queue);
}

void* GDKHOST_CALL gdkhost_dstorage_queue_error_event(
    gdkhost_IDStorageQueueX* queue)
{
    if (!queue || !queue->vtbl) return NULL;
    return queue->vtbl->GetErrorEvent(queue);
}

void GDKHOST_CALL gdkhost_dstorage_queue_retrieve_error(
    gdkhost_IDStorageQueueX* queue, gdkhost_dstorage_error_record* record)
{
    if (queue && queue->vtbl) queue->vtbl->RetrieveErrorRecord(queue, record);
}

void GDKHOST_CALL gdkhost_dstorage_queue_query(
    gdkhost_IDStorageQueueX* queue, gdkhost_dstorage_queue_info* info)
{
    if (queue && queue->vtbl) queue->vtbl->Query(queue, info);
}

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_queue_wait(
    gdkhost_IDStorageQueueX* queue, uint32_t timeout_ms)
{
    queue_impl* impl = queue ? (queue_impl*)queue->impl : NULL;
    DWORD result;
    if (!impl || impl->magic != QUEUE_MAGIC) return GDKHOST_E_POINTER;
    if (impl->pending == 0) return GDKHOST_S_OK;
    result = WaitForSingleObject(impl->idle_event, timeout_ms);
    if (result == WAIT_OBJECT_0) return GDKHOST_S_OK;
    if (result == WAIT_TIMEOUT) return GDKHOST_S_FALSE;
    return GDKHOST_E_FAIL;
}

uint8_t GDKHOST_CALL gdkhost_dstorage_status_is_complete(
    gdkhost_IDStorageStatusArrayX* status, uint32_t index)
{
    if (!status || !status->vtbl) return 0u;
    return status->vtbl->IsComplete(status, index);
}

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_status_hresult(
    gdkhost_IDStorageStatusArrayX* status, uint32_t index)
{
    if (!status || !status->vtbl) return GDKHOST_E_INVALIDARG;
    return status->vtbl->GetHResult(status, index);
}

void GDKHOST_CALL gdkhost_dstorage_file_close(gdkhost_IDStorageFileX* file)
{
    if (file && file->vtbl) file->vtbl->Close(file);
}

gdkhost_hresult GDKHOST_CALL gdkhost_dstorage_file_information(
    gdkhost_IDStorageFileX* file, void* info)
{
    if (!file || !file->vtbl) return GDKHOST_E_INVALIDARG;
    return file->vtbl->GetFileInformation(file, info);
}

uint32_t GDKHOST_CALL gdkhost_dstorage_release(void* object)
{
    void** vtbl;
    if (!object) return 0u;
    vtbl = *(void***)object;
    if (vtbl == (void**)&g_factory_vtbl) {
        return factory_release((gdkhost_IDStorageFactoryX*)object);
    }
    if (vtbl == (void**)&g_queue_vtbl) {
        return queue_release((gdkhost_IDStorageQueueX*)object);
    }
    if (vtbl == (void**)&g_file_vtbl) {
        return file_release((gdkhost_IDStorageFileX*)object);
    }
    if (vtbl == (void**)&g_status_vtbl) {
        return status_release((gdkhost_IDStorageStatusArrayX*)object);
    }
    return 0u;
}
