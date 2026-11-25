/* xmem.c -- clean-room host arena for xmem.dll.
 *
 * Two backing kinds:
 *
 *   CPU   one VirtualAlloc(MEM_RESERVE|MEM_COMMIT) region per allocation.
 *         A small block record sits at the region base and a 16-byte header
 *         immediately before the returned pointer.  VirtualQuery() is
 *         consulted before the header is read, so a foreign pointer is
 *         rejected without dereferencing arbitrary memory.
 *
 *   GPU   a console XALLOC word with a GRAPHICS_* memory type is backed by a
 *         D3D12 buffer.  The returned pointer is CPU-mapped (a CPU-visible
 *         custom heap where ReBAR permits, otherwise an upload mirror).  The
 *         registry in xmem_gpu.c maps the CPU range to the ID3D12Resource and
 *         its GPU VA.  XMemVirtualQuery reports GPU-readable only for these
 *         blocks, and the D3D layer can translate a pointer with
 *         gdkhost_xmem_gpu_resolve().
 *
 * See gdkhost/xmem.h for what is recovered and what is still NDA.
 */
#include "internal.h"
#include "xmem_gpu_internal.h"

#include <psapi.h>
#include <stdlib.h>

#define XMEM_BLOCK_MAGIC  0x584D424Bu /* 'XMBK' */
#define XMEM_HEADER_MAGIC 0x584D4844u /* 'XMHD' */

#define XMEM_DEFAULT_ALIGN  (64u * 1024u)
#define XMEM_MIN_ALIGN      (4u * 1024u)
#define XMEM_MAX_ALIGN      (256u * 1024u * 1024u)
#define XMEM_PAGE_SIZE      4096u

#define XMEM_KIND_CPU 0u
#define XMEM_KIND_GPU 1u

typedef struct xmem_block {
    uint32_t block_magic;
    uint32_t large_pages;
    void*    base;
    gdkhost_size region_size;
    void*    user;
    gdkhost_size user_size;
    uint64_t attributes;
    uint32_t alignment;
    uint32_t allocator_id;
    uint32_t pool;
    uint32_t memtype;
    uint32_t protect_requested;
    uint32_t kind;
    uint32_t page_size;
    uint32_t gpu_access;
    uint32_t reserved;
    gdkhost_gpu_alloc* gpu;
    struct xmem_block* prev;
    struct xmem_block* next;
} xmem_block;

typedef struct xmem_header {
    uint32_t header_magic;
    uint32_t reserved;
    xmem_block* owner;
} xmem_header;

static SRWLOCK g_lock = SRWLOCK_INIT;
static xmem_block* g_blocks = NULL;
static gdkhost_xmem_stats g_stats;
/* Title memory budget (user bytes); 0 = unlimited.  Guarded by g_lock. */
static uint64_t g_title_budget;

/* Freed-range quarantine.  VirtualQuery() alone cannot reject a freed block
 * whose pages remain committed (a D3D12 heap mapping, for example), so the
 * layer remembers recent frees and rejects them explicitly. */
#define XMEM_TOMBSTONE_COUNT 512u
typedef struct xmem_tombstone {
    uintptr_t base;
    gdkhost_size size;
} xmem_tombstone;

static xmem_tombstone g_tombstones[XMEM_TOMBSTONE_COUNT];
static uint32_t g_tombstone_next = 0;

/* Caller holds g_lock exclusively. */
static void tombstone_add_locked(void* p, gdkhost_size size)
{
    g_tombstones[g_tombstone_next].base = (uintptr_t)p;
    g_tombstones[g_tombstone_next].size = size;
    g_tombstone_next = (g_tombstone_next + 1) % XMEM_TOMBSTONE_COUNT;
}

/* Caller holds g_lock exclusively. */
static void tombstone_clear_locked(void* p, gdkhost_size size)
{
    uint32_t i;
    uintptr_t address = (uintptr_t)p;
    uintptr_t end = address + (uintptr_t)size;
    for (i = 0; i < XMEM_TOMBSTONE_COUNT; ++i) {
        if (g_tombstones[i].size != 0 &&
            address < g_tombstones[i].base + g_tombstones[i].size &&
            g_tombstones[i].base < end) {
            g_tombstones[i].size = 0;
        }
    }
}

/* Caller holds g_lock (shared or exclusive). */
static int tombstone_contains_locked(const void* p)
{
    uint32_t i;
    uintptr_t address = (uintptr_t)p;
    for (i = 0; i < XMEM_TOMBSTONE_COUNT; ++i) {
        if (g_tombstones[i].size != 0 &&
            address >= g_tombstones[i].base &&
            address < g_tombstones[i].base + g_tombstones[i].size) {
            return 1;
        }
    }
    return 0;
}

static GDKHOST_THREADLOCAL int g_last_error = GDKHOST_XMEM_OK;

static gdkhost_size round_up_size(gdkhost_size value, gdkhost_size alignment,
                                  gdkhost_size* out);
static uintptr_t align_up_ptr(uintptr_t value, gdkhost_size alignment);

static void set_error(int error)
{
    g_last_error = error;
}

static void note_failure(void)
{
    AcquireSRWLockExclusive(&g_lock);
    g_stats.failed_allocations += 1;
    ReleaseSRWLockExclusive(&g_lock);
}

int GDKHOST_CALL gdkhost_xmem_last_error(void)
{
    return g_last_error;
}

const char* GDKHOST_CALL gdkhost_xmem_error_string(int error)
{
    switch (error) {
    case GDKHOST_XMEM_OK:               return "ok";
    case GDKHOST_XMEM_ERR_INVALID_SIZE: return "invalid size";
    case GDKHOST_XMEM_ERR_INVALID_ALIGN:return "invalid alignment";
    case GDKHOST_XMEM_ERR_OUT_OF_MEMORY:return "out of memory";
    case GDKHOST_XMEM_ERR_FOREIGN_POINTER: return "foreign or already-freed pointer";
    case GDKHOST_XMEM_ERR_DOUBLE_FREE:  return "double free";
    case GDKHOST_XMEM_ERR_PROTECT:      return "VirtualProtect failed";
    case GDKHOST_XMEM_ERR_LARGE_PAGES:  return "large pages unavailable";
    case GDKHOST_XMEM_ERR_NOT_OWNED:    return "not a gdk-host allocation";
    case GDKHOST_XMEM_ERR_PSAPI:        return "PSAPI memory counters unavailable";
    case GDKHOST_XMEM_ERR_NO_GPU_DEVICE:return "no D3D12 device for GPU-visible memory";
    case GDKHOST_XMEM_ERR_GPU_FAILED:   return "D3D12 resource creation failed";
    case GDKHOST_XMEM_ERR_BUDGET:       return "GPU-visible budget exhausted";
    case GDKHOST_XMEM_ERR_NO_LOW4G:     return "driver did not place the GPU VA below 4 GiB";
    case GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE: return "not a GPU-visible allocation";
    case GDKHOST_XMEM_ERR_FREED:        return "freed memory";
    case GDKHOST_XMEM_ERR_GPU_STATE:    return "resource is not in a copyable state";
    default:                            return "unknown gdk-host xmem error";
    }
}

/* ------------------------------------------------------------------ */
/* attribute decoding                                                  */
/* ------------------------------------------------------------------ */
static int is_power_of_two(gdkhost_size v)
{
    return v && ((v & (v - 1)) == 0);
}

static uint32_t log2_u64(uint64_t v)
{
    uint32_t n = 0;
    while (v > 1 && n < 63) { v >>= 1; n++; }
    return n;
}

static uint64_t page_size_bytes(uint32_t code)
{
    switch (code) {
    case GDKHOST_XALLOC_PAGESIZE_4KB:  return 4096ull;
    case GDKHOST_XALLOC_PAGESIZE_64KB: return 65536ull;
    case GDKHOST_XALLOC_PAGESIZE_4MB:  return 4194304ull;
    default:                          return 4096ull;
    }
}

static const char* memory_type_name(uint32_t t)
{
    switch (t) {
    case GDKHOST_XALLOC_MEMTYPE_HEAP:       return "HEAP";
    case GDKHOST_XALLOC_MEMTYPE_GRAPHICS_1: return "GRAPHICS_1";
    case GDKHOST_XALLOC_MEMTYPE_GRAPHICS_2: return "GRAPHICS_2";
    case GDKHOST_XALLOC_MEMTYPE_GRAPHICS_3: return "GRAPHICS_3";
    case GDKHOST_XALLOC_MEMTYPE_GRAPHICS_4: return "GRAPHICS_4";
    case GDKHOST_XALLOC_MEMTYPE_GRAPHICS_5: return "GRAPHICS_5";
    case GDKHOST_XALLOC_MEMTYPE_GRAPHICS_6: return "GRAPHICS_6";
    case GDKHOST_XALLOC_MEMTYPE_PHYSICAL_1: return "PHYSICAL_1";
    case GDKHOST_XALLOC_MEMTYPE_PHYSICAL_2: return "PHYSICAL_2";
    case GDKHOST_XALLOC_MEMTYPE_PHYSICAL_3: return "PHYSICAL_3";
    default:                                return "UNKNOWN";
    }
}

static const char* allocator_class_name(uint32_t id)
{
    if (id <= GDKHOST_XALLOC_ALLOCATOR_GAME_MAX) return "game";
    if (id <= GDKHOST_XALLOC_ALLOCATOR_PLATFORM_MAX) return "platform";
    return "middleware";
}

static uint32_t allocator_class(uint32_t id)
{
    if (id <= GDKHOST_XALLOC_ALLOCATOR_GAME_MAX) return 0;
    if (id <= GDKHOST_XALLOC_ALLOCATOR_PLATFORM_MAX) return 1;
    return 2;
}

static uint32_t pool_for_allocator(uint32_t id)
{
    switch (allocator_class(id)) {
    case 0:  return GDKHOST_XMEM_POOL_TITLE;
    case 1:  return GDKHOST_XMEM_POOL_SYSTEM;
    default: return GDKHOST_XMEM_POOL_TOOLS;
    }
}

gdkhost_bool GDKHOST_CALL gdkhost_xalloc_decode(uint64_t attributes,
                                                gdkhost_xalloc_decoded* out)
{
    uint32_t page_code;
    uint32_t mem_type;
    uint32_t align_code;

    if (!out) return GDKHOST_FALSE;
    memset(out, 0, sizeof(*out));
    out->raw = attributes;
    out->object_type = (uint32_t)((attributes &
        GDKHOST_XALLOC_ATTR_OBJECT_TYPE_MASK) >>
        GDKHOST_XALLOC_ATTR_OBJECT_TYPE_SHIFT);
    page_code = (uint32_t)((attributes &
        GDKHOST_XALLOC_ATTR_PAGE_SIZE_MASK) >>
        GDKHOST_XALLOC_ATTR_PAGE_SIZE_SHIFT);
    out->page_size_code = page_code;
    out->page_size_bytes = page_size_bytes(page_code);
    out->allocator_id = (uint32_t)((attributes &
        GDKHOST_XALLOC_ATTR_ALLOCATOR_ID_MASK) >>
        GDKHOST_XALLOC_ATTR_ALLOCATOR_ID_SHIFT);
    out->allocator_class = allocator_class(out->allocator_id);
    out->allocator_class_name = allocator_class_name(out->allocator_id);

    align_code = (uint32_t)((attributes &
        GDKHOST_XALLOC_ATTR_ALIGNMENT_MASK) >>
        GDKHOST_XALLOC_ATTR_ALIGNMENT_SHIFT);
    out->alignment_code = align_code;
    out->alignment_bytes = GDKHOST_XALLOC_ALIGNMENT_BYTES(align_code);

    mem_type = (uint32_t)((attributes &
        GDKHOST_XALLOC_ATTR_MEMORY_TYPE_MASK) >>
        GDKHOST_XALLOC_ATTR_MEMORY_TYPE_SHIFT);
    out->memory_type = mem_type;
    out->memory_type_name = memory_type_name(mem_type);
    out->gpu_visible = (mem_type >= GDKHOST_XALLOC_MEMTYPE_GRAPHICS_MIN &&
                        mem_type <= GDKHOST_XALLOC_MEMTYPE_GRAPHICS_MAX) ? 1u : 0u;
    /* On the console a HEAP or GRAPHICS allocation is CPU-addressable; the
     * graphics types are the whole reason XMemAlloc returns a pointer that
     * both the CPU and the GPU use. */
    out->cpu_visible = (mem_type <= GDKHOST_XALLOC_MEMTYPE_GRAPHICS_MAX) ? 1u : 0u;
    out->reserved_bits_nonzero =
        ((attributes & GDKHOST_XALLOC_ATTR_RESERVED_MASK) != 0) ? 1u : 0u;
    out->is_known_word =
        (attributes == GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING ||
         attributes == GDKHOST_XMEM_ATTRIBUTE_BINK_RAD_HEAP) ? 1u : 0u;
    return GDKHOST_TRUE;
}

uint64_t GDKHOST_CALL gdkhost_xalloc_make_attributes(
    uint32_t allocator_id, uint32_t memory_type, uint32_t page_size,
    uint64_t alignment_bytes, uint32_t object_type)
{
    uint32_t align_code;
    if (alignment_bytes == 0) {
        align_code = 0;
    } else {
        if (!is_power_of_two((gdkhost_size)alignment_bytes)) return 0;
        align_code = log2_u64(alignment_bytes);
        if (align_code > 31) return 0;
    }
    return ((uint64_t)(object_type & 0x3FFFu)) |
           ((uint64_t)(page_size & 0x3u) <<
            GDKHOST_XALLOC_ATTR_PAGE_SIZE_SHIFT) |
           ((uint64_t)(allocator_id & 0xFFu) <<
            GDKHOST_XALLOC_ATTR_ALLOCATOR_ID_SHIFT) |
           ((uint64_t)align_code << GDKHOST_XALLOC_ATTR_ALIGNMENT_SHIFT) |
           ((uint64_t)(memory_type & 0xFu) <<
            GDKHOST_XALLOC_ATTR_MEMORY_TYPE_SHIFT);
}

static int is_host_encoded(uint64_t attributes)
{
    if (attributes == 0) return 1;
    if ((attributes & GDKHOST_XALLOC_MAGIC_MASK) != GDKHOST_XALLOC_MAGIC_BITS)
        return 0;
    return (attributes & ~GDKHOST_XALLOC_KNOWN_MASK) == 0;
}

static int is_console_word(uint64_t attributes)
{
    if (is_host_encoded(attributes)) return 0;
    return (attributes & GDKHOST_XALLOC_ATTR_RESERVED_MASK) == 0;
}

static void decode_attributes(uint64_t attributes, uint32_t* allocator_id,
                              uint32_t* pool, uint32_t* memtype,
                              uint32_t* protect_code, uint32_t* alignment_code,
                              uint32_t* page_code, uint32_t* flags,
                              uint32_t* alignment_bytes,
                              int* gpu_visible, int* opaque)
{
    int host_encoded = is_host_encoded(attributes);
    int console_word = is_console_word(attributes);

    *opaque = !host_encoded && !console_word;

    if (*opaque) {
        /* Unknown bits outside the recovered console layout.  Preserve the
         * raw value, do not guess at placement. */
        *allocator_id = 0;
        *pool = GDKHOST_XMEM_POOL_DEFAULT;
        *memtype = GDKHOST_XALLOC_MEMTYPE_HEAP;
        *protect_code = GDKHOST_XMEM_PROTECT_READWRITE;
        *alignment_code = 0;
        *page_code = GDKHOST_XALLOC_PAGESIZE_4KB;
        *flags = 0;
        *alignment_bytes = 0;
        *gpu_visible = 0;
        return;
    }

    if (console_word) {
        uint32_t align;
        *allocator_id = (uint32_t)((attributes &
            GDKHOST_XALLOC_ATTR_ALLOCATOR_ID_MASK) >>
            GDKHOST_XALLOC_ATTR_ALLOCATOR_ID_SHIFT);
        *pool = pool_for_allocator(*allocator_id);
        *memtype = (uint32_t)((attributes &
            GDKHOST_XALLOC_ATTR_MEMORY_TYPE_MASK) >>
            GDKHOST_XALLOC_ATTR_MEMORY_TYPE_SHIFT);
        *protect_code = GDKHOST_XMEM_PROTECT_READWRITE;
        align = (uint32_t)((attributes &
            GDKHOST_XALLOC_ATTR_ALIGNMENT_MASK) >>
            GDKHOST_XALLOC_ATTR_ALIGNMENT_SHIFT);
        *alignment_code = align;
        *alignment_bytes = (uint32_t)GDKHOST_XALLOC_ALIGNMENT_BYTES(align);
        *page_code = (uint32_t)((attributes &
            GDKHOST_XALLOC_ATTR_PAGE_SIZE_MASK) >>
            GDKHOST_XALLOC_ATTR_PAGE_SIZE_SHIFT);
        *flags = 0;
        *gpu_visible = (*memtype >= GDKHOST_XALLOC_MEMTYPE_GRAPHICS_MIN &&
                        *memtype <= GDKHOST_XALLOC_MEMTYPE_GRAPHICS_MAX) ? 1 : 0;
        return;
    }

    *allocator_id = (uint32_t)(attributes & GDKHOST_XALLOC_ALLOCATOR_ID_MASK);
    *pool = (uint32_t)((attributes & GDKHOST_XALLOC_POOL_MASK) >>
                       GDKHOST_XALLOC_POOL_SHIFT);
    *memtype = (uint32_t)((attributes & GDKHOST_XALLOC_MEMTYPE_MASK) >>
                          GDKHOST_XALLOC_MEMTYPE_SHIFT);
    *protect_code = (uint32_t)((attributes & GDKHOST_XALLOC_PROTECT_MASK) >>
                               GDKHOST_XALLOC_PROTECT_SHIFT);
    *alignment_code = (uint32_t)((attributes & GDKHOST_XALLOC_ALIGNMENT_MASK) >>
                                 GDKHOST_XALLOC_ALIGNMENT_SHIFT);
    *page_code = (uint32_t)((attributes & GDKHOST_XALLOC_PAGESIZE_MASK) >>
                            GDKHOST_XALLOC_PAGESIZE_SHIFT);
    *flags = (uint32_t)((attributes >> 32) & 0xFFu);
    *alignment_bytes = 0;
    *gpu_visible = 0;
}

static gdkhost_size alignment_from_code(uint32_t code)
{
    switch (code) {
    case GDKHOST_XMEM_ALIGN_4K:    return 4u * 1024u;
    case GDKHOST_XMEM_ALIGN_16K:   return 16u * 1024u;
    case GDKHOST_XMEM_ALIGN_64K:   return 64u * 1024u;
    case GDKHOST_XMEM_ALIGN_256K:  return 256u * 1024u;
    case GDKHOST_XMEM_ALIGN_1M:    return 1024u * 1024u;
    case GDKHOST_XMEM_ALIGN_4M:    return 4u * 1024u * 1024u;
    case GDKHOST_XMEM_ALIGN_16M:   return 16u * 1024u * 1024u;
    case GDKHOST_XMEM_ALIGN_64M:   return 64u * 1024u * 1024u;
    case GDKHOST_XMEM_ALIGN_256M:  return 256u * 1024u * 1024u;
    case GDKHOST_XMEM_ALIGN_DEFAULT:
    default:                       return XMEM_DEFAULT_ALIGN;
    }
}

static DWORD protection_from_code(uint32_t code)
{
    switch (code) {
    case GDKHOST_XMEM_PROTECT_READONLY:    return PAGE_READONLY;
    case GDKHOST_XMEM_PROTECT_NOACCESS:    return PAGE_NOACCESS;
    case GDKHOST_XMEM_PROTECT_EXECUTE_READ:return PAGE_EXECUTE_READ;
    case GDKHOST_XMEM_PROTECT_EXECUTE_RW:  return PAGE_EXECUTE_READWRITE;
    case GDKHOST_XMEM_PROTECT_READWRITE:
    default:                               return PAGE_READWRITE;
    }
}

/* ------------------------------------------------------------------ */
/* statistics                                                          */
/* ------------------------------------------------------------------ */
static void stats_add_locked(const xmem_block* block)
{
    g_stats.live_bytes += block->user_size;
    g_stats.live_blocks += 1;
    g_stats.total_allocations += 1;
    g_stats.reserved_bytes += block->region_size;
    {
        gdkhost_size commit = 0;
        if (round_up_size(block->region_size, XMEM_PAGE_SIZE, &commit))
            g_stats.committed_bytes += commit;
        else
            g_stats.committed_bytes += block->region_size;
    }
    if (block->large_pages) g_stats.large_page_allocations += 1;
    g_stats.pool_bytes[block->pool & 7u] += block->user_size;
    if (g_stats.live_bytes > g_stats.peak_bytes)
        g_stats.peak_bytes = g_stats.live_bytes;
}

static void stats_remove_locked(const xmem_block* block)
{
    if (g_stats.live_bytes >= block->user_size)
        g_stats.live_bytes -= block->user_size;
    else
        g_stats.live_bytes = 0;
    if (g_stats.live_blocks) g_stats.live_blocks -= 1;
    if (g_stats.reserved_bytes >= block->region_size)
        g_stats.reserved_bytes -= block->region_size;
    else
        g_stats.reserved_bytes = 0;
    {
        gdkhost_size commit = 0;
        if (round_up_size(block->region_size, XMEM_PAGE_SIZE, &commit)) {
            if (g_stats.committed_bytes >= commit)
                g_stats.committed_bytes -= commit;
            else
                g_stats.committed_bytes = 0;
        }
    }
    if (block->pool < 8u) {
        if (g_stats.pool_bytes[block->pool] >= block->user_size)
            g_stats.pool_bytes[block->pool] -= block->user_size;
        else
            g_stats.pool_bytes[block->pool] = 0;
    }
}

static gdkhost_size round_up_size(gdkhost_size value, gdkhost_size alignment,
                                  gdkhost_size* out)
{
    if (!out || alignment == 0 || !is_power_of_two(alignment)) return 0;
    if (value > (gdkhost_size)-1 - (alignment - 1)) return 0;
    *out = (value + alignment - 1) & ~(alignment - 1);
    return 1;
}

static uintptr_t align_up_ptr(uintptr_t value, gdkhost_size alignment)
{
    return (value + (uintptr_t)(alignment - 1)) & ~(uintptr_t)(alignment - 1);
}

/* ------------------------------------------------------------------ */
/* allocation                                                          */
/* ------------------------------------------------------------------ */
static void* xmem_alloc_impl(gdkhost_size size, gdkhost_size alignment,
                             uint64_t attributes, uint32_t host_flags)
{
    uint32_t allocator_id, pool, memtype, protect_code, alignment_code;
    uint32_t page_code, flags, attr_alignment;
    int gpu_visible = 0;
    int opaque = 0;
    DWORD protect;
    DWORD alloc_flags = MEM_COMMIT | MEM_RESERVE;
    gdkhost_size total;
    gdkhost_size commit_size;
    SIZE_T large_page_min;
    void* base = NULL;
    void* user = NULL;
    xmem_block* block;
    xmem_header* header;
    uintptr_t user_addr = 0;
    int large_pages = 0;
    int console_word;
    int explicit_alignment = (alignment != 0);

    set_error(GDKHOST_XMEM_OK);

    if (size == 0) {
        set_error(GDKHOST_XMEM_ERR_INVALID_SIZE);
        note_failure();
        return NULL;
    }
    if (size > (gdkhost_size)-1 / 2) {
        set_error(GDKHOST_XMEM_ERR_INVALID_SIZE);
        note_failure();
        return NULL;
    }
    {
        /* Console title memory budget.  A console hands the title a fixed
         * pool, so an allocation past it fails instead of over-committing the
         * host.  Checked before any host memory is reserved. */
        uint64_t budget;
        uint64_t live;
        AcquireSRWLockShared(&g_lock);
        budget = g_title_budget;
        live = g_stats.live_bytes;
        ReleaseSRWLockShared(&g_lock);
        if (budget != 0u && (live + (uint64_t)size) > budget) {
            set_error(GDKHOST_XMEM_ERR_BUDGET);
            note_failure();
            gdkhost_log(1, "xmem: allocation would exceed the title memory "
                           "budget");
            return NULL;
        }
    }

    decode_attributes(attributes, &allocator_id, &pool, &memtype,
                      &protect_code, &alignment_code, &page_code, &flags,
                      &attr_alignment, &gpu_visible, &opaque);
    console_word = is_console_word(attributes);
    if (opaque) {
        gdkhost_log(1, "xmem: opaque attribute word; using default alignment "
                       "and CPU placement (value preserved)");
    }

    /* Resolve alignment.  Console words carry log2(bytes); explicit
     * allocation always wins.  GPU allocations accept small alignments
     * (32/256 bytes) because D3D12 can place them at an offset. */
    if (alignment == 0) {
        if (console_word && attr_alignment != 0)
            alignment = attr_alignment;
        else
            alignment = alignment_from_code(alignment_code);
    }
    if (gpu_visible) {
        if (!is_power_of_two(alignment) || alignment > XMEM_MAX_ALIGN ||
            alignment < 4) {
            set_error(GDKHOST_XMEM_ERR_INVALID_ALIGN);
            note_failure();
            return NULL;
        }
    } else {
        /* A console HEAP word may encode a sub-page alignment (Bink uses
         * 32 bytes).  The host page minimum applies; an explicit
         * gdkhost_xmem_alloc_aligned() request is validated, never clamped. */
        if (!explicit_alignment && alignment < XMEM_MIN_ALIGN)
            alignment = XMEM_MIN_ALIGN;
        if (!is_power_of_two(alignment) || alignment < XMEM_MIN_ALIGN ||
            alignment > XMEM_MAX_ALIGN) {
            set_error(GDKHOST_XMEM_ERR_INVALID_ALIGN);
            note_failure();
            return NULL;
        }
    }

    block = (xmem_block*)calloc(1, sizeof(*block));
    if (!block) {
        set_error(GDKHOST_XMEM_ERR_OUT_OF_MEMORY);
        note_failure();
        return NULL;
    }

    if (gpu_visible && (host_flags & GDKHOST_XMEM_ALLOC_FORCE_CPU) == 0) {
        gdkhost_gpu_alloc* gpu = NULL;
        gdkhost_hresult hr = gdkhost__gpu_alloc(
            size, alignment, host_flags, attributes, memtype, allocator_id,
            &user, &gpu);
        if (hr != GDKHOST_S_OK) {
            int err = (int)hr;
            if ((host_flags & GDKHOST_XMEM_ALLOC_REQUIRE_GPU) ||
                err != (int)GDKHOST_XMEM_ERR_NO_GPU_DEVICE) {
                free(block);
                set_error(err);
                note_failure();
                return NULL;
            }
            gdkhost_log(1, "xmem: no D3D12 device for a GPU-visible word; "
                           "falling back to CPU memory (not GPU-readable)");
            gpu_visible = 0;
        } else {
            block->block_magic = XMEM_BLOCK_MAGIC;
            block->kind = XMEM_KIND_GPU;
            block->base = NULL;
            block->region_size = gdkhost__gpu_committed_bytes(gpu);
            block->user = user;
            block->user_size = size;
            block->attributes = attributes;
            block->alignment = (uint32_t)alignment;
            block->allocator_id = allocator_id;
            block->pool = pool;
            block->memtype = memtype;
            block->protect_requested = GDKHOST_XMEM_PROTECT_READWRITE;
            block->page_size = (uint32_t)page_size_bytes(page_code);
            block->gpu_access = GDKHOST_XMEM_GPU_ACCESS_BOTH;
            block->gpu = gpu;

            AcquireSRWLockExclusive(&g_lock);
            tombstone_clear_locked(user, size);
            block->prev = NULL;
            block->next = g_blocks;
            if (g_blocks) g_blocks->prev = block;
            g_blocks = block;
            stats_add_locked(block);
            ReleaseSRWLockExclusive(&g_lock);
            return user;
        }
    }

    /* Plain CPU memory. */
    if (gpu_visible) {
        /* FORCE_CPU, or no D3D12 device: keep the raw word but allocate
         * ordinary memory.  A 32/256-byte console alignment is raised to
         * the host page minimum; the CPU pointer is still usable, but
         * XMemVirtualQuery will honestly report gpu_access == 0. */
        gpu_visible = 0;
        if (alignment < XMEM_MIN_ALIGN) alignment = XMEM_MIN_ALIGN;
    }
    protect = protection_from_code(protect_code);
    /* Keep host pages cached (PAGE_READWRITE) on discrete PC: PAGE_WRITECOMBINE
     * and PAGE_NOCACHE make CPU reads (~10 ms/draw in Scaleform IB/VB uploads)
     * ~500x slower with no PC GPU benefit, while block->memtype still preserves
     * the requested console memory type for XMemVirtualQuery. */
    (void)memtype;
    if (flags & (GDKHOST_XALLOC_FLAG_LARGE_PAGES >> 32)) {
        large_page_min = GetLargePageMinimum();
        if (large_page_min) alloc_flags |= MEM_LARGE_PAGES;
    }

    if (size > (gdkhost_size)-1 - sizeof(xmem_block) - sizeof(xmem_header) -
                   (alignment - 1)) {
        free(block);
        set_error(GDKHOST_XMEM_ERR_INVALID_SIZE);
        note_failure();
        return NULL;
    }
    total = sizeof(xmem_block) + sizeof(xmem_header) + (alignment - 1) + size;
    if (!round_up_size(total, XMEM_PAGE_SIZE, &commit_size))
        commit_size = total;

    base = gdkhost__valloc40(commit_size, alloc_flags, PAGE_READWRITE, 0);
    if (!base && (alloc_flags & MEM_LARGE_PAGES)) {
        alloc_flags &= ~MEM_LARGE_PAGES;
        base = gdkhost__valloc40(commit_size, alloc_flags, PAGE_READWRITE, 0);
        if (base) {
            gdkhost_log(1, "xmem: large-page allocation unavailable; "
                           "fell back to normal pages");
        }
    }
    if (!base) {
        free(block);
        set_error(GDKHOST_XMEM_ERR_OUT_OF_MEMORY);
        note_failure();
        return NULL;
    }
    large_pages = (alloc_flags & MEM_LARGE_PAGES) != 0;
    {
        static volatile LONG64 g_xmem_sum = 0;
        LONG64 cur = InterlockedAdd64(&g_xmem_sum, (LONG64)commit_size);
        if ((cur >> 29) != ((cur - (LONG64)commit_size) >> 29)) {
            fprintf(stderr, "MEM_AUDIT xmem_cpu: sum=%lldMB last=%lluMB\n",
                    (long long)(cur >> 20), (unsigned long long)(commit_size >> 20));
            fflush(stderr);
        }
    }

    user_addr = align_up_ptr((uintptr_t)base + sizeof(xmem_block) +
                                 sizeof(xmem_header),
                             alignment);
    user = (void*)user_addr;

    block->block_magic = XMEM_BLOCK_MAGIC;
    block->large_pages = (uint32_t)large_pages;
    block->kind = XMEM_KIND_CPU;
    block->base = base;
    block->region_size = commit_size;
    block->user = user;
    block->user_size = size;
    block->attributes = attributes;
    block->alignment = (uint32_t)alignment;
    block->allocator_id = allocator_id;
    block->pool = pool;
    block->memtype = memtype;
    block->protect_requested = protect_code;
    block->page_size = (uint32_t)page_size_bytes(page_code);
    block->gpu_access = 0;
    block->gpu = NULL;

    header = (xmem_header*)(user_addr - sizeof(xmem_header));
    header->header_magic = XMEM_HEADER_MAGIC;
    header->reserved = 0;
    header->owner = block;

    if (protect != PAGE_READWRITE) {
        uintptr_t protect_start = user_addr & ~(uintptr_t)(XMEM_PAGE_SIZE - 1);
        uintptr_t protect_end = align_up_ptr(user_addr + size, XMEM_PAGE_SIZE);
        DWORD old_protect = 0;
        if (protect_end <= protect_start ||
            !VirtualProtect((void*)protect_start,
                            (SIZE_T)(protect_end - protect_start),
                            protect, &old_protect)) {
            VirtualFree(base, 0, MEM_RELEASE);
            free(block);
            set_error(GDKHOST_XMEM_ERR_PROTECT);
            note_failure();
            return NULL;
        }
    }

    AcquireSRWLockExclusive(&g_lock);
    tombstone_clear_locked(user, size);
    block->prev = NULL;
    block->next = g_blocks;
    if (g_blocks) g_blocks->prev = block;
    g_blocks = block;
    stats_add_locked(block);
    ReleaseSRWLockExclusive(&g_lock);

    return user;
}

void* GDKHOST_CALL gdkhost_xmem_alloc(gdkhost_size size, uint64_t attributes)
{
    return xmem_alloc_impl(size, 0, attributes, 0);
}

void* GDKHOST_CALL gdkhost_xmem_alloc_aligned(gdkhost_size size,
                                              gdkhost_size alignment,
                                              uint64_t attributes)
{
    return xmem_alloc_impl(size, alignment, attributes, 0);
}

void* GDKHOST_CALL gdkhost_xmem_alloc_ex(gdkhost_size size,
                                         gdkhost_size alignment,
                                         uint64_t attributes,
                                         uint32_t host_flags)
{
    return xmem_alloc_impl(size, alignment, attributes, host_flags);
}

void GDKHOST_CALL gdkhost_xmem_free(void* p, uint64_t attributes)
{
    MEMORY_BASIC_INFORMATION mbi;
    xmem_header* header = NULL;
    xmem_block* block = NULL;
    xmem_block* it;
    void* base = NULL;
    uint64_t block_attributes;
    uint32_t kind;

    set_error(GDKHOST_XMEM_OK);
    if (!p) return;

    if (VirtualQuery(p, &mbi, sizeof mbi) == 0) {
        set_error(GDKHOST_XMEM_ERR_FOREIGN_POINTER);
        return;
    }

    if (mbi.State == MEM_COMMIT) {
        if (VirtualQuery((const unsigned char*)p - sizeof(xmem_header),
                         &mbi, sizeof mbi) != 0 &&
            mbi.State == MEM_COMMIT) {
            header = (xmem_header*)((unsigned char*)p - sizeof(xmem_header));
            if (header->header_magic != XMEM_HEADER_MAGIC) header = NULL;
        }
    }

    /* Find the block by its user pointer under the lock.  Never trust
     * header->owner until it has been matched against the live list. */
    AcquireSRWLockExclusive(&g_lock);
    for (it = g_blocks; it; it = it->next) {
        if (it->user == p) {
            block = it;
            break;
        }
    }
    if (!block || block->block_magic != XMEM_BLOCK_MAGIC) {
        ReleaseSRWLockExclusive(&g_lock);
        set_error(GDKHOST_XMEM_ERR_FOREIGN_POINTER);
        return;
    }
    if (block->kind == XMEM_KIND_CPU) {
        if (!header || header->owner != block || block->base != mbi.AllocationBase) {
            ReleaseSRWLockExclusive(&g_lock);
            set_error(GDKHOST_XMEM_ERR_FOREIGN_POINTER);
            return;
        }
    }

    if (block->prev) block->prev->next = block->next;
    else g_blocks = block->next;
    if (block->next) block->next->prev = block->prev;
    stats_remove_locked(block);
    tombstone_add_locked(p, block->user_size);
    base = block->base;
    block_attributes = block->attributes;
    kind = block->kind;
    block->block_magic = 0;
    if (header) header->header_magic = 0;
    {
        gdkhost_gpu_alloc* gpu = block->gpu;
        ReleaseSRWLockExclusive(&g_lock);

        if (attributes != 0 && attributes != block_attributes) {
            gdkhost_log(2, "xmem: free attributes differ from allocation "
                           "attributes; the block header is authoritative");
        }
        if (kind == XMEM_KIND_GPU) {
            gdkhost__gpu_free(gpu);
        } else {
            VirtualFree(base, 0, MEM_RELEASE);
        }
        free(block);
    }
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_get_stats(gdkhost_xmem_stats* out)
{
    if (!out) return GDKHOST_E_POINTER;
    if (out->struct_size != 0 && out->struct_size < sizeof(*out))
        return GDKHOST_E_INVALIDARG;
    if (out->version != 0 && out->version != GDKHOST_XMEM_STATS_VERSION)
        return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&g_lock);
    *out = g_stats;
    out->struct_size = (uint32_t)sizeof(*out);
    out->version = GDKHOST_XMEM_STATS_VERSION;
    ReleaseSRWLockExclusive(&g_lock);
    gdkhost__gpu_counters(out);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_set_title_budget(uint64_t bytes)
{
    AcquireSRWLockExclusive(&g_lock);
    g_title_budget = bytes;
    ReleaseSRWLockExclusive(&g_lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_get_title_budget(uint64_t* used,
                                                           uint64_t* limit)
{
    AcquireSRWLockShared(&g_lock);
    if (used) *used = g_stats.live_bytes;
    if (limit) *limit = g_title_budget;
    ReleaseSRWLockShared(&g_lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_reset_stats(void)
{
    xmem_block* it;
    gdkhost_xmem_stats fresh;

    AcquireSRWLockExclusive(&g_lock);
    memset(&fresh, 0, sizeof fresh);
    for (it = g_blocks; it; it = it->next) {
        fresh.live_bytes += it->user_size;
        fresh.live_blocks += 1;
        fresh.reserved_bytes += it->region_size;
        {
            gdkhost_size commit = 0;
            if (round_up_size(it->region_size, XMEM_PAGE_SIZE, &commit))
                fresh.committed_bytes += commit;
            else
                fresh.committed_bytes += it->region_size;
        }
        if (it->large_pages) fresh.large_page_allocations += 1;
        fresh.pool_bytes[it->pool & 7u] += it->user_size;
    }
    fresh.peak_bytes = fresh.live_bytes;
    fresh.struct_size = (uint32_t)sizeof(fresh);
    fresh.version = GDKHOST_XMEM_STATS_VERSION;
    g_stats = fresh;
    ReleaseSRWLockExclusive(&g_lock);
    gdkhost__gpu_counters(&g_stats);
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* XMemVirtualQuery                                                    */
/* ------------------------------------------------------------------ */
static gdkhost_bool xmem_query_impl(
    gdkhost_handle process, const void* address,
    gdkhost_xmem_basic_information* buffer, size_t buffer_size)
{
    MEMORY_BASIC_INFORMATION mbi;
    xmem_block* it;
    xmem_block* owner = NULL;
    uint32_t requested_size;
    int write_extension;
    uint8_t scratch[sizeof(gdkhost_xmem_basic_information)];

    set_error(GDKHOST_XMEM_OK);
    if (!buffer) {
        set_error(GDKHOST_XMEM_ERR_NOT_OWNED);
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    /* Never read the caller's buffer: a console caller passes exactly 0x40
     * bytes, so any field past 0x40 is someone else's memory. */
    requested_size = (uint32_t)(buffer_size > 0xFFFFFFFFu ? 0xFFFFFFFFu : buffer_size);
    if (requested_size < GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE) {
        set_error(GDKHOST_XMEM_ERR_NOT_OWNED);
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    if (process != NULL && process != GetCurrentProcess()) {
        set_error(GDKHOST_XMEM_ERR_NOT_OWNED);
        SetLastError(ERROR_INVALID_HANDLE);
        return GDKHOST_FALSE;
    }

    write_extension = (requested_size >= sizeof(*buffer));

    AcquireSRWLockShared(&g_lock);
    if (tombstone_contains_locked(address)) {
        ReleaseSRWLockShared(&g_lock);
        memset(scratch, 0, GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE);
        memcpy(buffer, scratch, GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE);
        set_error(GDKHOST_XMEM_ERR_FREED);
        SetLastError(ERROR_INVALID_ADDRESS);
        return GDKHOST_FALSE;
    }
    ReleaseSRWLockShared(&g_lock);

    memset(&mbi, 0, sizeof mbi);
    if (!VirtualQuery(address, &mbi, sizeof mbi)) {
        set_error(GDKHOST_XMEM_ERR_NOT_OWNED);
        return GDKHOST_FALSE;
    }
    if (mbi.State == MEM_FREE) {
        /* A just-freed XMem block lands here.  Reject it explicitly rather
         * than reporting a not-owned free region as if it were memory. */
        memset(scratch, 0, GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE);
        memcpy(buffer, scratch, GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE);
        set_error(GDKHOST_XMEM_ERR_FREED);
        SetLastError(ERROR_INVALID_ADDRESS);
        return GDKHOST_FALSE;
    }

    /* Always write the 0x40-byte console prefix.  Only touch the host
     * extension when the caller asked for it. */
    memset(scratch, 0, sizeof scratch);
    {
        gdkhost_xmem_basic_information* out =
            (gdkhost_xmem_basic_information*)scratch;
        out->base_address = (void*)mbi.BaseAddress;
        out->allocation_base = mbi.AllocationBase;
        out->allocation_protect = mbi.AllocationProtect;
        out->page_size = XMEM_PAGE_SIZE;
        out->region_size = (gdkhost_size)mbi.RegionSize;
        out->state = mbi.State;
        out->protect = mbi.Protect;
        out->type = mbi.Type;
        out->gpu_access = 0;
        out->memory_type = GDKHOST_XALLOC_MEMTYPE_HEAP;
    }

    AcquireSRWLockShared(&g_lock);
    for (it = g_blocks; it; it = it->next) {
        if ((const unsigned char*)address >= (const unsigned char*)it->user &&
            (const unsigned char*)address <
                (const unsigned char*)it->user + it->user_size) {
            owner = it;
            break;
        }
    }
    if (owner) {
        gdkhost_xmem_basic_information* out =
            (gdkhost_xmem_basic_information*)scratch;
        out->state = MEM_COMMIT;
        out->allocation_base = owner->base ? owner->base : owner->user;
        out->region_size = owner->user_size;
        out->allocation_protect = protection_from_code(owner->protect_requested);
        out->protect = protection_from_code(owner->protect_requested);
        out->type = MEM_PRIVATE;
        out->allocator_id = owner->allocator_id;
        out->gpu_access = owner->gpu_access;
        out->memory_type = owner->memtype;
        out->attributes = owner->attributes;
        out->page_size = owner->page_size ? owner->page_size : XMEM_PAGE_SIZE;
        if (owner->kind == XMEM_KIND_GPU && owner->gpu) {
            gdkhost_xmem_gpu_info gi;
            memset(&gi, 0, sizeof gi);
            gi.struct_size = (uint32_t)sizeof gi;
            if (gdkhost_xmem_gpu_get_info(owner->user, &gi) == GDKHOST_S_OK) {
                out->gpu_access = GDKHOST_XMEM_GPU_ACCESS_BOTH;
            } else {
                out->gpu_access = 0;
            }
            if (write_extension) {
                uint64_t delta = (uint64_t)((const unsigned char*)address -
                                            (const unsigned char*)owner->user);
                out->is_owned = 1;
                out->pool = owner->pool;
                out->gpu_va = gi.gpu_va + delta;
                out->gpu_resource = gi.resource;
                out->offset_in_resource = gi.gpu_offset + delta;
                out->gpu_size = gi.size;
                out->gpu_backend = gi.backend;
                out->low4g_ok = gi.low4g_ok;
                out->is_gpu_visible = out->gpu_access ? 1u : 0u;
            }
        } else if (write_extension) {
            out->is_owned = 1;
            out->pool = owner->pool;
            out->is_gpu_visible = 0;
        }
    }
    ReleaseSRWLockShared(&g_lock);

    {
        gdkhost_xmem_basic_information* out =
            (gdkhost_xmem_basic_information*)scratch;
        out->struct_size = (uint32_t)sizeof(*out);
        out->version = GDKHOST_XMEM_BASIC_INFORMATION_VERSION;
        if (write_extension) {
            memcpy(buffer, scratch, sizeof(*buffer));
        } else {
            memcpy(buffer, scratch, GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE);
        }
    }
    return GDKHOST_TRUE;
}

/* Console ABI: writes exactly the 0x40-byte prefix, reads nothing. */
gdkhost_bool GDKHOST_CALL gdkhost_xmem_virtual_query(
    gdkhost_handle process, const void* address,
    gdkhost_xmem_basic_information* buffer)
{
    return xmem_query_impl(process, address, buffer,
                           GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE);
}

/* Host API: buffer_size >= sizeof(*buffer) also returns the host extension. */
gdkhost_bool GDKHOST_CALL gdkhost_xmem_virtual_query_ex(
    gdkhost_handle process, const void* address,
    gdkhost_xmem_basic_information* buffer, size_t buffer_size)
{
    return xmem_query_impl(process, address, buffer, buffer_size);
}

/* ------------------------------------------------------------------ */
/* PSAPI bridge                                                        */
/* ------------------------------------------------------------------ */
typedef BOOL (WINAPI* fn_get_process_memory_info)(HANDLE,
                                                  PROCESS_MEMORY_COUNTERS*,
                                                  DWORD);
typedef BOOL (WINAPI* fn_get_performance_info)(PPERFORMANCE_INFORMATION, DWORD);

static INIT_ONCE g_psapi_once = INIT_ONCE_STATIC_INIT;
static fn_get_process_memory_info g_get_process_memory_info = NULL;
static fn_get_performance_info g_get_performance_info = NULL;

static BOOL CALLBACK psapi_init(PINIT_ONCE once, PVOID parameter, PVOID* context)
{
    HMODULE kernel;
    HMODULE psapi;
    (void)once;
    (void)parameter;
    (void)context;

    kernel = GetModuleHandleW(L"kernel32.dll");
    if (kernel) {
        g_get_process_memory_info = (fn_get_process_memory_info)
            (void*)GetProcAddress(kernel, "K32GetProcessMemoryInfo");
        g_get_performance_info = (fn_get_performance_info)
            (void*)GetProcAddress(kernel, "K32GetPerformanceInfo");
    }
    if (!g_get_process_memory_info || !g_get_performance_info) {
        psapi = (HMODULE)gdkhost__load_system(L"psapi.dll");
        if (psapi) {
            if (!g_get_process_memory_info)
                g_get_process_memory_info = (fn_get_process_memory_info)
                    (void*)GetProcAddress(psapi, "GetProcessMemoryInfo");
            if (!g_get_performance_info)
                g_get_performance_info = (fn_get_performance_info)
                    (void*)GetProcAddress(psapi, "GetPerformanceInfo");
        }
    }
    return TRUE;
}

/* Fill the whole host structure in a local scratch, then copy only the bytes
 * the caller's buffer can hold.  The console ABI (0x80) is a strict bound: a
 * 0xC0-byte write into a 0x80-byte guest buffer was a stack overrun. */
_Static_assert(GDKHOST_XMEM_WORKING_SET_CONSOLE_SIZE ==
                   offsetof(gdkhost_xmem_working_set_statistics, flags_used),
               "the console prefix must end at flags_used");
_Static_assert(sizeof(gdkhost_xmem_working_set_statistics) == 0xC0u,
               "the host working-set structure is 0xC0 bytes");
static gdkhost_bool working_set_impl(
    uint32_t working_set_flags,
    gdkhost_xmem_working_set_statistics* statistics, size_t buffer_size,
    int validate_tags)
{
    PROCESS_MEMORY_COUNTERS_EX pmc;
    PERFORMANCE_INFORMATION perf;
    int have_process = 0;
    int have_limit = 0;
    uint32_t flags = working_set_flags ? working_set_flags
                                       : GDKHOST_XMEM_WORKING_SET_ALL;
    gdkhost_xmem_stats arena;
    gdkhost_xmem_working_set_statistics out;
    uint64_t gpu_live = 0;
    size_t copy_size;

    set_error(GDKHOST_XMEM_OK);
    if (!statistics) {
        set_error(GDKHOST_XMEM_ERR_NOT_OWNED);
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    if (buffer_size < (size_t)GDKHOST_XMEM_WORKING_SET_CONSOLE_SIZE) {
        /* The caller cannot even hold the console-visible prefix. */
        set_error(GDKHOST_XMEM_ERR_NOT_OWNED);
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    /* The console ABI writes the buffer and never interprets it, so it reads
     * nothing: a guest that leaves the buffer uninitialised must still get
     * statistics.  Only the bounded host form, which explicitly asks for the
     * host extension, validates its struct_size/version tags. */
    if (validate_tags) {
        if (statistics->struct_size != 0 &&
            statistics->struct_size < sizeof(*statistics)) {
            set_error(GDKHOST_XMEM_ERR_NOT_OWNED);
            SetLastError(ERROR_INVALID_PARAMETER);
            return GDKHOST_FALSE;
        }
        if (statistics->version != 0 &&
            statistics->version != GDKHOST_XMEM_WORKING_SET_STATISTICS_VERSION) {
            set_error(GDKHOST_XMEM_ERR_NOT_OWNED);
            SetLastError(ERROR_INVALID_PARAMETER);
            return GDKHOST_FALSE;
        }
    }

    memset(&out, 0, sizeof out);
    out.struct_size = (uint32_t)sizeof(out);
    out.version = GDKHOST_XMEM_WORKING_SET_STATISTICS_VERSION;
    out.flags_used = flags;

    /* FSR4 passes 0x20000001: bit 0 is TITLE, bit 29 is unknown.  Treat any
     * unknown bit as a request for the process-wide counters. */
    if ((flags & ~GDKHOST_XMEM_WORKING_SET_TITLE) != 0) {
        InitOnceExecuteOnce(&g_psapi_once, psapi_init, NULL, NULL);
        if (g_get_process_memory_info) {
            memset(&pmc, 0, sizeof pmc);
            if (g_get_process_memory_info(GetCurrentProcess(),
                                          (PROCESS_MEMORY_COUNTERS*)&pmc,
                                          (DWORD)sizeof pmc)) {
                have_process = 1;
                out.working_set_size = (uint64_t)pmc.WorkingSetSize;
                out.peak_working_set_size = (uint64_t)pmc.PeakWorkingSetSize;
                out.pagefile_usage = (uint64_t)pmc.PagefileUsage;
                out.peak_pagefile_usage = (uint64_t)pmc.PeakPagefileUsage;
                out.page_fault_count = (uint64_t)pmc.PageFaultCount;
            }
        }
        if (g_get_performance_info) {
            memset(&perf, 0, sizeof perf);
            if (g_get_performance_info(&perf, (DWORD)sizeof perf) &&
                perf.PageSize != 0) {
                uint64_t page = (uint64_t)perf.PageSize;
                have_limit = 1;
                out.total_commit_limit = (uint64_t)perf.CommitLimit * page;
                out.total_commit_used = (uint64_t)perf.CommitTotal * page;
                if (out.total_commit_limit >= out.total_commit_used) {
                    out.available_commit =
                        out.total_commit_limit - out.total_commit_used;
                }
            }
        }
        if (!have_process) {
            set_error(GDKHOST_XMEM_ERR_PSAPI);
            SetLastError(ERROR_PROC_NOT_FOUND);
            return GDKHOST_FALSE;
        }
    }

    memset(&arena, 0, sizeof arena);
    (void)gdkhost_xmem_get_stats(&arena);
    gpu_live = arena.gpu_live_bytes;

    /* GPU-visible bytes are not in the Windows process working set (they are
     * in VRAM), but on the console they are part of the title footprint.
     * Add them so FSR4's delta accounting sees an allocation.  The separate
     * title_gpu_bytes field keeps the split visible. */
    out.working_set_size += gpu_live;

    AcquireSRWLockShared(&g_lock);
    out.title_working_set = g_stats.live_bytes;
    out.title_commit = g_stats.committed_bytes;
    out.title_peak = g_stats.peak_bytes;
    ReleaseSRWLockShared(&g_lock);

    gdkhost__gpu_ws_counters(&out);
    out.partitions_available |= GDKHOST_XMEM_WS_HAVE_TITLE_ARENA;
    if (have_process) out.partitions_available |= GDKHOST_XMEM_WS_HAVE_PROCESS;
    if (have_limit) out.partitions_available |= GDKHOST_XMEM_WS_HAVE_LIMIT;
    if (arena.gpu_allocations)
        out.partitions_available |= GDKHOST_XMEM_WS_HAVE_GPU;

    copy_size = buffer_size < sizeof(out) ? buffer_size : sizeof(out);
    memcpy(statistics, &out, copy_size);
    return GDKHOST_TRUE;
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_get_working_set_statistics(
    uint32_t working_set_flags,
    gdkhost_xmem_working_set_statistics* statistics)
{
    /* Console ABI: write 0x80 bytes, read nothing. */
    return working_set_impl(working_set_flags, statistics,
                            GDKHOST_XMEM_WORKING_SET_CONSOLE_SIZE, 0);
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_get_working_set_statistics_ex(
    uint32_t working_set_flags,
    gdkhost_xmem_working_set_statistics* statistics,
    size_t buffer_size)
{
    /* Host form: tags are validated once the caller can hold the whole
     * structure, which is the only case where the extension is written. */
    return working_set_impl(
        working_set_flags, statistics, buffer_size,
        buffer_size >= sizeof(gdkhost_xmem_working_set_statistics) ? 1 : 0);
}
