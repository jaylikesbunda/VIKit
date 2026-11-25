/* dxil_cache_autoload.h -- map or install a devicex-cache.pack snapshot.
 *
 * The pack is the local file written by build_dxil_autoload.py: a 24-byte
 * header <8sIIQ> (magic "DXXPACK1", version 1, count, index_offset), payload
 * bytes [24, index_offset), then exactly `count` index rows of 24 bytes
 * <QQII> {shader_hash, offset, size, flags}.  All row metadata is validated
 * while opening; a malformed pack is refused.
 *
 * Two consumers:
 *  - devicex_dxil_cache_mmap_*: a read-only trusted local snapshot for fast
 *    hash lookups (binary search, no blob reads, no allocation).
 *  - devicex_dxil_cache_load_dir: fully validates every payload (DXBC magic
 *    and declared size) and installs the rows into a devicex proxy via the
 *    setter, exactly once.
 *
 * Only the local pack authored by the builder is consumed -- no directory
 * scan and no disk fallback. */
#ifndef GDKHOST_DXIL_CACHE_AUTOLOAD_H
#define GDKHOST_DXIL_CACHE_AUTOLOAD_H

#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <windows.h>

#include "devicex/devicex_proxy.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef int (DEVICEX_CALL *devicex_dxil_cache_set_fn)(
    void*, const devicex_dxil_cache_entry*, uint32_t);

typedef struct devicex_dxil_cache_load_stats {
    uint32_t entries, logical_entries;
    uint64_t replacement_bytes;
    double load_ms;
} devicex_dxil_cache_load_stats;

/* Little-endian scalar reads that never assume alignment. */
static inline uint32_t dxil_pack_u32(const void* p) {
    uint32_t v;
    memcpy(&v, p, 4);
    return v;
}
static inline uint64_t dxil_pack_u64(const void* p) {
    uint64_t v;
    memcpy(&v, p, 8);
    return v;
}

/* Read-only view over a validated pack.  Zero-initialize before open.
 * Borrowed pointers returned by find stay valid until close. */
typedef struct devicex_dxil_cache_mmap {
    const unsigned char* view;   /* mapped file base */
    const unsigned char* index;  /* first 24-byte index row */
    uint32_t count;              /* number of rows */
} devicex_dxil_cache_mmap;

/* Map and validate `<directory>/devicex-cache.pack`.  `cache` must be
 * zero-initialized; an already-open handle is refused.  Validates the header
 * and every row's metadata (strictly increasing keys, bounded offsets and
 * sizes, known flags) but deliberately does not read payload bytes -- this
 * is a trusted local snapshot authored by the builder.  Both file handles
 * are closed once the view is mapped.  Returns 1 on success, 0 otherwise
 * (leaving the handle zeroed). */
static inline int devicex_dxil_cache_mmap_open(
        devicex_dxil_cache_mmap* cache, const char* directory) {
    char path[1024];
    int written;
    HANDLE file = INVALID_HANDLE_VALUE;
    HANDLE mapping = NULL;
    const unsigned char* view = NULL;
    if (!cache || !directory) return 0;
    if (cache->view || cache->index || cache->count) return 0;
    written = snprintf(path, sizeof(path), "%s/%s", directory, "devicex-cache.pack");
    if (written < 0 || (size_t)written >= sizeof(path)) return 0;
    file = CreateFileA(path, GENERIC_READ,
                       FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                       NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE) return 0;
    {
        LARGE_INTEGER fsz;
        uint64_t size, index_offset, prev_key = 0;
        uint32_t count, i;
        const unsigned char* index;
        if (!GetFileSizeEx(file, &fsz) || fsz.QuadPart < 24) goto fail;
        mapping = CreateFileMappingW(file, NULL, PAGE_READONLY, 0, 0, NULL);
        if (!mapping) goto fail;
        view = (const unsigned char*)MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        if (!view) goto fail;
        CloseHandle(mapping);
        mapping = NULL;
        CloseHandle(file);
        file = INVALID_HANDLE_VALUE;

        size = (uint64_t)fsz.QuadPart;
        if (memcmp(view, "DXXPACK1", 8) != 0) goto fail;
        if (dxil_pack_u32(view + 8) != 1u) goto fail;
        count = dxil_pack_u32(view + 12);
        index_offset = dxil_pack_u64(view + 16);
        if (!count || count > (1u << 20)) goto fail;
        if (index_offset < 24u || index_offset > size) goto fail;
        if (size - index_offset != (uint64_t)count * 24u) goto fail;
        index = view + index_offset;
        for (i = 0; i < count; ++i) {
            const unsigned char* row = index + (size_t)i * 24u;
            const uint64_t key = dxil_pack_u64(row);
            const uint64_t off = dxil_pack_u64(row + 8);
            const uint64_t len = dxil_pack_u32(row + 16);
            const uint32_t flags = dxil_pack_u32(row + 20);
            if (i > 0 && key <= prev_key) goto fail;  /* strictly increasing */
            prev_key = key;
            if (off < 24u || off > index_offset ||
                len < 32u || len > index_offset - off) goto fail;
            if (flags & ~DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL) goto fail;
        }
        cache->view = view;
        cache->index = index;
        cache->count = count;
        return 1;
    }
fail:
    if (view) UnmapViewOfFile(view);
    if (mapping) CloseHandle(mapping);
    if (file != INVALID_HANDLE_VALUE) CloseHandle(file);
    return 0;
}

/* Unmap the view and zero the handle.  Safe on a zeroed or failed handle. */
static inline void devicex_dxil_cache_mmap_close(devicex_dxil_cache_mmap* cache) {
    if (!cache) return;
    if (cache->view) UnmapViewOfFile((const void*)cache->view);
    cache->view = NULL;
    cache->index = NULL;
    cache->count = 0;
}

/* Binary search for `hash`.  On miss every requested output is zeroed.
 * Concurrent finds on the same open handle are safe as long as the owner
 * does not close it. */
static inline int devicex_dxil_cache_mmap_find(
        const devicex_dxil_cache_mmap* cache, uint64_t hash,
        const void** ptr, size_t* size, int* is_logical) {
    uint32_t lo, hi;
    if (ptr) *ptr = NULL;
    if (size) *size = 0;
    if (is_logical) *is_logical = 0;
    if (!cache || !cache->view || !cache->index) return 0;
    lo = 0;
    hi = cache->count;
    while (lo < hi) {
        const uint32_t mid = lo + (hi - lo) / 2;
        const unsigned char* row = cache->index + (size_t)mid * 24u;
        const uint64_t key = dxil_pack_u64(row);
        if (key < hash) lo = mid + 1;
        else if (key > hash) hi = mid;
        else {
            if (ptr) *ptr = cache->view + dxil_pack_u64(row + 8);
            if (size) *size = dxil_pack_u32(row + 16);
            if (is_logical)
                *is_logical = (dxil_pack_u32(row + 20) &
                               DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL) != 0;
            return 1;
        }
    }
    return 0;
}

/* Load `<directory>/devicex-cache.pack` and hand the rows to `setter` exactly
 * once.  In addition to the mmap_open metadata validation this path checks
 * every payload's DXBC magic and declared container size.  Returns 1 only
 * when the setter reports success; `stats` is zeroed up front and filled
 * only on success; load_ms measures open through install and cleanup. */
static inline int devicex_dxil_cache_load_dir(
        void* proxy, const char* directory, devicex_dxil_cache_set_fn setter,
        devicex_dxil_cache_load_stats* stats) {
    LARGE_INTEGER freq, t0, t1;
    devicex_dxil_cache_mmap cache;
    devicex_dxil_cache_entry* rows = NULL;
    int rc = 0;
    if (stats) memset(stats, 0, sizeof(*stats));
    QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&t0);
    memset(&cache, 0, sizeof(cache));
    if (!proxy || !directory || !setter) goto done;
    if (!devicex_dxil_cache_mmap_open(&cache, directory)) goto done;
    rows = (devicex_dxil_cache_entry*)calloc(cache.count, sizeof(*rows));
    if (!rows) goto done;
    {
        uint64_t bytes = 0;
        uint32_t logical = 0, i;
        for (i = 0; i < cache.count; ++i) {
            const unsigned char* row = cache.index + (size_t)i * 24u;
            const uint64_t key = dxil_pack_u64(row);
            const uint64_t off = dxil_pack_u64(row + 8);
            const uint64_t len = dxil_pack_u32(row + 16);
            const uint32_t flags = dxil_pack_u32(row + 20);
            const unsigned char* payload = cache.view + off;
            if (memcmp(payload, "DXBC", 4) != 0 ||
                dxil_pack_u32(payload + 24) != (uint32_t)len) goto done;
            rows[i].shader_hash = key;
            rows[i].replacement = payload;
            rows[i].replacement_size = (size_t)len;
            rows[i].label = NULL;
            rows[i].flags = flags;
            bytes += len;
            if (flags & DEVICEX_DXIL_CACHE_FLAG_LOGICAL_HLSL) ++logical;
        }
        if (setter(proxy, rows, cache.count) != 1) goto done;
        if (stats) {
            stats->entries = cache.count;
            stats->logical_entries = logical;
            stats->replacement_bytes = bytes;
        }
        rc = 1;
    }

done:
    free(rows);
    devicex_dxil_cache_mmap_close(&cache);
    QueryPerformanceCounter(&t1);
    if (rc && stats)
        stats->load_ms = (double)(t1.QuadPart - t0.QuadPart) * 1000.0 /
                         (double)freq.QuadPart;
    return rc;
}

#ifdef __cplusplus
}
#endif

#endif /* GDKHOST_DXIL_CACHE_AUTOLOAD_H */
