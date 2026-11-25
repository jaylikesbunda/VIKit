/* xmem_stub.c -- clean-room replacement for xmem.dll allocation.
 *
 * This is a title-memory *arena*, not a console memory model: it provides the
 * two functions every observed importer actually uses (XMemAlloc / XMemFree)
 * plus port-side statistics.  Attribute bits are treated as hints because their
 * values are not recoverable from the shipped binaries.
 *
 * The unrecovered query functions return failure rather than filling a guessed
 * structure.  That is deliberate: a wrong layout handed to third-party
 * middleware is worse than a clean E_NOTIMPL.
 */
#include "gdkabi_internal.h"

typedef struct xmem_block {
    struct xmem_block* next;
    struct xmem_block* prev;
    void*  base;            /* pointer returned by malloc */
    size_t size;            /* user size */
    uint32_t attributes;
    uint32_t magic;
} xmem_block;

#define XMEM_MAGIC 0x584D454Du /* 'XMEM' */
#define XMEM_ALIGN 16u

static xmem_block* g_blocks = NULL;
static gdkabi_xmem_stats g_stats;

typedef struct xmem_header {
    uint32_t magic;         /* XMEM_MAGIC when this really is our block */
    uint32_t reserved;
    xmem_block* owner;      /* back-pointer for O(1) free */
} xmem_header;

static size_t align_up(size_t v, size_t a) { return (v + (a - 1)) & ~(a - 1); }

void* GDKABI_CALL gdkabi_xmem_alloc(gdkabi_size size, uint32_t attributes)
{
    size_t total;
    unsigned char* raw;
    xmem_block* blk;
    void* user;

    if (size == 0) size = 1;
    total = sizeof(xmem_block) + sizeof(xmem_header) + XMEM_ALIGN + size;

    raw = (unsigned char*)malloc(total);
    if (!raw) {
        gdkabi_lock();
        g_stats.failed_allocations++;
        gdkabi_unlock();
        return NULL;
    }

    blk = (xmem_block*)raw;
    user = (void*)align_up((size_t)(raw + sizeof(xmem_block) + sizeof(xmem_header)),
                           XMEM_ALIGN);

    blk->base = raw;
    blk->size = size;
    blk->attributes = attributes;
    blk->magic = XMEM_MAGIC;
    {
        xmem_header* hdr = (xmem_header*)((unsigned char*)user - sizeof(xmem_header));
        hdr->magic = XMEM_MAGIC;
        hdr->reserved = 0;
        hdr->owner = blk;
    }

    gdkabi_lock();
    blk->prev = NULL;
    blk->next = g_blocks;
    if (g_blocks) g_blocks->prev = blk;
    g_blocks = blk;
    g_stats.live_bytes += size;
    g_stats.total_allocations++;
    g_stats.live_blocks++;
    if (g_stats.live_bytes > g_stats.peak_bytes) g_stats.peak_bytes = g_stats.live_bytes;
    gdkabi_unlock();

    return user;
}

void GDKABI_CALL gdkabi_xmem_free(void* p, uint32_t attributes)
{
    xmem_header* hdr;
    xmem_block* blk;
    (void)attributes;

    if (!p) return;
    hdr = (xmem_header*)((unsigned char*)p - sizeof(xmem_header));
    if (hdr->magic != XMEM_MAGIC) {
        gdkabi_log(0, "xmem_free: pointer not owned by this arena");
        return;
    }
    blk = hdr->owner;
    if (!blk || blk->magic != XMEM_MAGIC) {
        gdkabi_log(0, "xmem_free: corrupt block header");
        return;
    }

    gdkabi_lock();
    if (blk->prev) blk->prev->next = blk->next;
    else g_blocks = blk->next;
    if (blk->next) blk->next->prev = blk->prev;
    if (g_stats.live_bytes >= blk->size) g_stats.live_bytes -= blk->size;
    if (g_stats.live_blocks) g_stats.live_blocks--;
    gdkabi_unlock();

    blk->magic = 0;
    free(blk->base);
}

gdkabi_hresult GDKABI_CALL gdkabi_xmem_get_stats(gdkabi_xmem_stats* out)
{
    if (!out) return GDKABI_E_POINTER;
    gdkabi_lock();
    *out = g_stats;
    gdkabi_unlock();
    return GDKABI_S_OK;
}

gdkabi_hresult GDKABI_CALL gdkabi_xmem_reset_stats(void)
{
    gdkabi_lock();
    memset(&g_stats, 0, sizeof g_stats);
    gdkabi_unlock();
    return GDKABI_S_OK;
}

#if GDKABI_ENABLE_UNRECOVERED
gdkabi_size GDKABI_CALL gdkabi_xmem_virtual_query(const void* address,
                                                  void* out_region,
                                                  gdkabi_size region_size)
{
    (void)address; (void)out_region; (void)region_size;
    GDKABI_NOT_IMPLEMENTED("XMemVirtualQuery (structure layout unrecovered)");
    return 0;
}

gdkabi_hresult GDKABI_CALL gdkabi_xmem_get_working_set_statistics(void* out_statistics)
{
    (void)out_statistics;
    GDKABI_NOT_IMPLEMENTED("XMemGetWorkingSetStatistics (structure layout unrecovered)");
    return GDKABI_E_NOTIMPL;
}
#endif
