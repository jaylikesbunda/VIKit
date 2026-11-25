/* apu_heap.c -- AcpHal.dll APU heap functions as a CPU heap.
 *
 * SOURCED signatures (docs.xbox.com ApuCreateHeap, ApuAlloc, ApuFree,
 * ApuHeapGetState, ApuMapApuAddress, ApuMapVirtualAddress; text saved under
 * <testbed>\psychonauts2\evidence\docs).  OBSERVED: 32-bit APU_ADDRESS and
 * flags values 1/2 (see gdkhost/xbox_standins.h).  The audio processor does
 * not exist on the host: this is plain committed CPU memory, and an "APU
 * address" is (offset in the heap reservation + 0x10000).
 *
 * Modified 2026-11-23: AcpHalCreate is no longer refused.  src/acphal.c now
 * creates an IAcpHal host client and AcpHalAllocateShapeContexts reserves its
 * context arrays through gdkhost_apu_alloc() below, so an APU address can
 * reach a title.  Nothing is ever handed to ACP/SHAPE/XMA hardware -- there is
 * none -- and a notification address is only written as ordinary CPU memory.
 *
 * Modified 2026-11-24: ApuHeapGetState is HOSTED with its exact ABI
 * (HRESULT(ApuHeapState*, UINT32 flags), a caller-owned 0x14-byte buffer).
 * It used to be an unbound named trap.  The state is the selected pool's real
 * accounting (free/allocated/lost/largest block/allocation count), which is
 * stronger than the adapted xvalkyrie client (GPL-3.0, acphal.cpp
 * apu_heap_state) that reports a fixed 256 MiB free / 64 MiB largest block
 * because its regions live in unrelated VirtualAlloc arenas.
 */
#include "internal.h"
#include "gdkhost/xbox_standins.h"

#include <stdarg.h>
#include <stdlib.h>

#define APU_ADDRESS_BIAS 0x10000u
#define APU_DEFAULT_CACHED    (64u << 20)
#define APU_DEFAULT_NONCACHED (1u << 20)

/* ApuHeapState is five UINT32 fields in the documented order (SOURCED:
 * docs.xbox.com ApuHeapState), so the caller's buffer is 0x14 bytes on every
 * platform and no field has padding. */
_Static_assert(sizeof(gdkhost_apu_heap_state) == 0x14,
               "ApuHeapState is 0x14 bytes (5 x UINT32)");

typedef struct apu_block {
    uint32_t offset;
    uint32_t size;
    struct apu_block* next;          /* sorted by offset */
} apu_block;

typedef struct apu_pool {
    uint32_t begin;                  /* offset range of the pool */
    uint32_t end;
    apu_block* blocks;
} apu_pool;

static SRWLOCK g_apu_lock = SRWLOCK_INIT;
static uint8_t* g_apu_base;
static uint32_t g_apu_size;
static apu_pool g_pools[2];          /* 0 cached, 1 non-cached */
static uint32_t g_live;

static void alog(int level, const char* fmt, ...)
{
    char line[400];
    va_list ap;
    int n = snprintf(line, sizeof line, "standin: AcpHal.dll!");
    va_start(ap, fmt);
    vsnprintf(line + n, sizeof line - (size_t)n, fmt, ap);
    va_end(ap);
    gdkhost_log(level, line);
}

static gdkhost_hresult heap_create_locked(uint32_t cached, uint32_t noncached)
{
    uint64_t total;
    if (noncached == 0) noncached = APU_DEFAULT_NONCACHED;
    cached = (cached + 0xFFFFu) & ~0xFFFFu;
    noncached = (noncached + 0xFFFFu) & ~0xFFFFu;
    total = (uint64_t)cached + noncached;
    if (total > 0xF0000000ull) return GDKHOST_E_OUTOFMEMORY; /* 32-bit addresses */
    g_apu_base = (uint8_t*)VirtualAlloc(NULL, (SIZE_T)total, MEM_RESERVE | MEM_COMMIT,
                                        PAGE_READWRITE);
    if (!g_apu_base) return GDKHOST_E_OUTOFMEMORY;
    g_apu_size = (uint32_t)total;
    g_pools[0].begin = 0;
    g_pools[0].end = cached;
    g_pools[1].begin = cached;
    g_pools[1].end = (uint32_t)total;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_apu_create_heap(uint32_t cached_bytes,
                                                     uint32_t noncached_bytes)
{
    gdkhost_hresult hr;
    if (cached_bytes == 0) {
        alog(1, "ApuCreateHeap(0, %u) -> E_INVALIDARG", noncached_bytes);
        return GDKHOST_E_INVALIDARG;
    }
    AcquireSRWLockExclusive(&g_apu_lock);
    if (g_apu_base) {
        ReleaseSRWLockExclusive(&g_apu_lock);
        alog(1, "ApuCreateHeap(%u, %u): heap already allocated", cached_bytes,
             noncached_bytes);
        return GDKHOST_APU_E_HEAP_ALREADY_ALLOCATED;
    }
    hr = heap_create_locked(cached_bytes, noncached_bytes);
    ReleaseSRWLockExclusive(&g_apu_lock);
    alog(2, "ApuCreateHeap(cached %u, non-cached %u) -> 0x%08lX (CPU heap)",
         cached_bytes, noncached_bytes, (unsigned long)(uint32_t)hr);
    return hr;
}

static int is_pow2(uint32_t v) { return v && !(v & (v - 1)); }

gdkhost_hresult GDKHOST_CALL gdkhost_apu_alloc(void** virtual_address,
                                               uint32_t* apu_address, uint32_t size,
                                               uint32_t alignment, uint32_t flags)
{
    apu_pool* pool;
    apu_block** link;
    apu_block* node;
    uint32_t cursor;
    if (virtual_address) *virtual_address = NULL;
    if (apu_address) *apu_address = 0;
    if (!virtual_address || size == 0 || alignment < 4 || (alignment & 3) ||
        !is_pow2(alignment) ||
        (flags != GDKHOST_APU_ALLOC_CACHED && flags != GDKHOST_APU_ALLOC_NONCACHED)) {
        alog(1, "ApuAlloc(size %u, align %u, flags %u) -> E_INVALIDARG", size,
             alignment, flags);
        return GDKHOST_E_INVALIDARG;
    }
    AcquireSRWLockExclusive(&g_apu_lock);
    if (!g_apu_base &&
        heap_create_locked(APU_DEFAULT_CACHED, APU_DEFAULT_NONCACHED) != GDKHOST_S_OK) {
        ReleaseSRWLockExclusive(&g_apu_lock);
        return GDKHOST_E_OUTOFMEMORY;
    }
    pool = &g_pools[flags == GDKHOST_APU_ALLOC_NONCACHED ? 1 : 0];
    cursor = pool->begin;
    link = &pool->blocks;
    for (;;) {
        uint32_t aligned = (cursor + alignment - 1) & ~(alignment - 1);
        uint32_t limit = *link ? (*link)->offset : pool->end;
        if (aligned >= cursor && (uint64_t)aligned + size <= limit) {
            cursor = aligned;
            break;
        }
        if (!*link) {
            ReleaseSRWLockExclusive(&g_apu_lock);
            alog(1, "ApuAlloc(size %u, align %u, flags %u) -> E_OUTOFMEMORY", size,
                 alignment, flags);
            return GDKHOST_E_OUTOFMEMORY;
        }
        cursor = (*link)->offset + (*link)->size;
        link = &(*link)->next;
    }
    node = (apu_block*)malloc(sizeof *node);
    if (!node) {
        ReleaseSRWLockExclusive(&g_apu_lock);
        return GDKHOST_E_OUTOFMEMORY;
    }
    node->offset = cursor;
    node->size = size;
    node->next = *link;
    *link = node;
    g_live++;
    memset(g_apu_base + cursor, 0, size);
    *virtual_address = g_apu_base + cursor;
    if (apu_address) *apu_address = cursor + APU_ADDRESS_BIAS;
    ReleaseSRWLockExclusive(&g_apu_lock);
    return GDKHOST_S_OK;
}

/* Find the block containing offset; returns the link pointing at it. */
static apu_block** find_block(uint32_t offset, int exact)
{
    int p;
    for (p = 0; p < 2; p++) {
        apu_block** link = &g_pools[p].blocks;
        while (*link) {
            apu_block* b = *link;
            if (exact ? b->offset == offset
                      : (offset >= b->offset && offset < b->offset + b->size))
                return link;
            link = &b->next;
        }
    }
    return NULL;
}

void GDKHOST_CALL gdkhost_apu_free(void* virtual_address)
{
    apu_block** link;
    if (!virtual_address) return;
    AcquireSRWLockExclusive(&g_apu_lock);
    if (!g_apu_base || (uint8_t*)virtual_address < g_apu_base ||
        (uint8_t*)virtual_address >= g_apu_base + g_apu_size ||
        !(link = find_block((uint32_t)((uint8_t*)virtual_address - g_apu_base), 1))) {
        ReleaseSRWLockExclusive(&g_apu_lock);
        alog(1, "ApuFree(%p): not an ApuAlloc block (ignored)", virtual_address);
        return;
    }
    {
        apu_block* b = *link;
        *link = b->next;
        free(b);
        g_live--;
    }
    ReleaseSRWLockExclusive(&g_apu_lock);
}

/* Snapshot one pool for ApuHeapGetState.  Called with g_apu_lock held.
 *
 * The blocks are kept in ascending offset order, so the unallocated spans are
 * the pool's head, the gaps between consecutive blocks and the pool's tail.
 * The allocator is a first-fit scan from the pool start, so every such span is
 * allocatable and the largest of them is the documented
 * maximumBlockSizeAvailable.  bytesLost is 0: nothing is stranded by an
 * alignment request here (the padding is simply part of the following free
 * span and stays allocatable), so every unallocated byte is bytesFree. */
static void pool_state_locked(const apu_pool* pool, gdkhost_apu_heap_state* out)
{
    uint32_t cursor = pool->begin;
    uint32_t allocated = 0, count = 0, largest = 0;
    const apu_block* b;
    for (b = pool->blocks; b; b = b->next) {
        uint32_t gap = b->offset > cursor ? b->offset - cursor : 0;
        if (gap > largest) largest = gap;
        allocated += b->size;
        count++;
        cursor = b->offset + b->size;
    }
    if (pool->end > cursor) {
        uint32_t gap = pool->end - cursor;
        if (gap > largest) largest = gap;
    }
    out->bytes_allocated = allocated;
    out->bytes_lost = 0;
    out->allocation_count = count;
    out->bytes_free = (pool->end - pool->begin) - allocated;
    out->maximum_block_size_available = largest;
}

gdkhost_hresult GDKHOST_CALL gdkhost_apu_heap_get_state(
    gdkhost_apu_heap_state* state, uint32_t flags)
{
    gdkhost_apu_heap_state snapshot;
    uint32_t pool_index;
    if (!state) {
        alog(1, "ApuHeapGetState(NULL, %u) -> E_INVALIDARG", flags);
        return GDKHOST_E_INVALIDARG;
    }
    if (flags == GDKHOST_APU_ALLOC_NONCACHED) {
        pool_index = 1;
    } else {
        if (flags != GDKHOST_APU_ALLOC_CACHED)
            alog(1, "ApuHeapGetState: flags %u is neither APU_ALLOC_CACHED nor "
                    "APU_ALLOC_NONCACHED; reporting the cached heap", flags);
        pool_index = 0;
    }
    AcquireSRWLockExclusive(&g_apu_lock);
    if (!g_apu_base &&
        heap_create_locked(APU_DEFAULT_CACHED, APU_DEFAULT_NONCACHED) != GDKHOST_S_OK) {
        ReleaseSRWLockExclusive(&g_apu_lock);
        alog(1, "ApuHeapGetState(flags %u) -> E_OUTOFMEMORY (no heap)", flags);
        return GDKHOST_E_OUTOFMEMORY;
    }
    pool_state_locked(&g_pools[pool_index], &snapshot);
    ReleaseSRWLockExclusive(&g_apu_lock);
    /* Exactly the five documented dwords, and only after the snapshot: the
     * caller's buffer is never read and never overrun. */
    state->bytes_free = snapshot.bytes_free;
    state->bytes_allocated = snapshot.bytes_allocated;
    state->bytes_lost = snapshot.bytes_lost;
    state->maximum_block_size_available = snapshot.maximum_block_size_available;
    state->allocation_count = snapshot.allocation_count;
    alog(3, "ApuHeapGetState(%s): %u free, %u allocated, %u lost, largest %u, "
            "%u blocks", pool_index ? "non-cached" : "cached",
         snapshot.bytes_free, snapshot.bytes_allocated, snapshot.bytes_lost,
         snapshot.maximum_block_size_available, snapshot.allocation_count);
    return GDKHOST_S_OK;
}

void* GDKHOST_CALL gdkhost_apu_map_apu_address(uint32_t apu_address)
{
    void* p = NULL;
    AcquireSRWLockShared(&g_apu_lock);
    if (g_apu_base && apu_address >= APU_ADDRESS_BIAS &&
        apu_address - APU_ADDRESS_BIAS < g_apu_size &&
        find_block(apu_address - APU_ADDRESS_BIAS, 0)) {
        p = g_apu_base + (apu_address - APU_ADDRESS_BIAS);
    }
    ReleaseSRWLockShared(&g_apu_lock);
    return p;
}

uint32_t GDKHOST_CALL gdkhost_apu_map_virtual_address(const void* virtual_address)
{
    uint32_t a = 0;
    AcquireSRWLockShared(&g_apu_lock);
    if (g_apu_base && (const uint8_t*)virtual_address >= g_apu_base &&
        (const uint8_t*)virtual_address < g_apu_base + g_apu_size) {
        uint32_t off = (uint32_t)((const uint8_t*)virtual_address - g_apu_base);
        if (find_block(off, 0)) a = off + APU_ADDRESS_BIAS;
    }
    ReleaseSRWLockShared(&g_apu_lock);
    return a;
}

uint32_t GDKHOST_CALL gdkhost_apu_live_blocks(void)
{
    uint32_t n;
    AcquireSRWLockShared(&g_apu_lock);
    n = g_live;
    ReleaseSRWLockShared(&g_apu_lock);
    return n;
}
