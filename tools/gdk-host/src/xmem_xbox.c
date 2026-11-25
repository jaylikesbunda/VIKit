/* xmem_xbox.c -- Xbox page-size / physical-page surface of xmem.dll on a PC.
 *
 * See gdkhost/xbox_standins.h for the signatures and their provenance.
 *
 * Physical pages
 * --------------
 * A page frame is 64 KiB of a pagefile-backed section.  Sections are created
 * in chunks of GDKHOST_XPHYS_CHUNK_FRAMES frames; every chunk also has one
 * private read/write "backing view" used to zero frames on allocation (and by
 * tests to inspect a frame).  A frame number (PFN) is
 *     GDKHOST_XPHYS_PFN_BASE + chunk * GDKHOST_XPHYS_CHUNK_FRAMES + index
 * so 0 and small integers are never valid frames.
 *
 * Mappable reservations
 * ---------------------
 * XMemVirtualAlloc(MEM_PHYSICAL | MEM_RESERVE) creates a placeholder
 * reservation (VirtualAlloc2 + MEM_RESERVE_PLACEHOLDER).  The reservation is
 * tracked as an array of 64 KiB slots, each either a placeholder, private
 * committed memory (a later MEM_COMMIT into the reservation) or a view of one
 * frame (MapViewOfFile3 + MEM_REPLACE_PLACEHOLDER).  Mapping the same frame
 * into two slots, or two reservations, therefore aliases the same RAM.
 * Unmapping returns a slot to a placeholder; when every slot is a
 * placeholder again the reservation is coalesced, so the guest's own
 * VirtualFree(base, 0, MEM_RELEASE) releases all of it.
 *
 * Scatter form (2026-11-23, RAGE-on-Scarlett ABI prep)
 * ----------------------------------------------------
 * gdkhost_xmem_map_physical_pages_scatter() is the documented
 * XMemMapPhysicalPagesScatter: a BOOL, an array of virtual addresses that need
 * not be contiguous or in one reservation, a parallel PFN array, and a zero
 * entry (or a NULL array) that unmaps instead of mapping.  It reuses the same
 * slot bookkeeping as the single-range form, so aliasing, cache-attribute and
 * unmapping behaviour are identical.  See gdkhost/xbox_standins.h for the
 * documented error behaviour.
 */
#include "internal.h"
#include "gdkhost/xbox_standins.h"

#include <stdarg.h>
#include <stdlib.h>

#define GDKHOST_XPHYS_PAGE          ((SIZE_T)GDKHOST_XMEM_PHYSICAL_PAGE_SIZE)
#define GDKHOST_XPHYS_CHUNK_FRAMES  1024u         /* 64 MiB per section */
#define GDKHOST_XPHYS_MAX_CHUNKS    512u          /* 32 GiB address of frames */
#define GDKHOST_XPHYS_PFN_BASE      0x100000u

#define SLOT_PLACEHOLDER  (-1)
#define SLOT_PRIVATE      (-2)

typedef PVOID (WINAPI* fn_virtual_alloc2)(HANDLE, PVOID, SIZE_T, ULONG, ULONG,
                                          MEM_EXTENDED_PARAMETER*, ULONG);
typedef PVOID (WINAPI* fn_map_view3)(HANDLE, HANDLE, PVOID, ULONG64, SIZE_T,
                                     ULONG, ULONG, MEM_EXTENDED_PARAMETER*, ULONG);
typedef BOOL (WINAPI* fn_unmap_view2)(HANDLE, PVOID, ULONG);

typedef struct xphys_chunk {
    HANDLE   section;
    uint8_t* backing;                 /* private RW view of the whole chunk */
    uint8_t  state[GDKHOST_XPHYS_CHUNK_FRAMES];   /* 0 free, 1 allocated */
    uint32_t maps[GDKHOST_XPHYS_CHUNK_FRAMES];    /* live views */
    uint8_t  cache[GDKHOST_XPHYS_CHUNK_FRAMES];   /* 0 coherent, 1 NC, 2 WC */
} xphys_chunk;

typedef struct xregion {
    uint8_t* base;
    SIZE_T   size;
    uint32_t nslots;
    int64_t* slots;                   /* SLOT_* or global frame index */
    gdkhost_xmem_xbox_attributes attr;
    uint8_t  cache;
    /* Console GPU-view pairing.  A title reserves the same size of 64 KiB
     * pages twice: a CPU view (readable) and, right after, a GPU-only view
     * (PAGE_NOACCESS | PAGE_GRAPHICS_NOACCESS).  It maps physical pages only
     * into the CPU view but places GPU resources (Bink video planes) in the
     * GPU view, which on the console is the same memory.  gpu_peer (on the
     * CPU view) names the GPU view's base; every map/unmap in the CPU view is
     * mirrored there with views of the same section frames. */
    uint8_t* gpu_peer;
    uint8_t  is_gpu_view;
} xregion;

/* Attribute records of ordinary (non-placeholder) reservations. */
#define XATTR_RING 4096u

typedef struct xstate {
    SRWLOCK lock;
    int initialised;
    fn_virtual_alloc2 va2;
    fn_map_view3 map3;
    fn_unmap_view2 unmap2;
    xphys_chunk* chunks[GDKHOST_XPHYS_MAX_CHUNKS];
    uint32_t chunk_count;
    uint64_t frame_limit;
    xregion* regions;
    uint32_t region_count;
    uint32_t region_cap;
    gdkhost_xmem_xbox_attributes ring[XATTR_RING];
    uint32_t ring_next;
    uint32_t ring_used;
    gdkhost_xmem_xbox_stats stats;
} xstate;

/* zero-initialised; SRWLOCK_INIT is all zeros */
static xstate g_x;

static void xlog(int level, const char* fmt, ...)
{
    char line[512];
    va_list ap;
    int n = snprintf(line, sizeof line, "standin: xmem.dll!");
    va_start(ap, fmt);
    vsnprintf(line + n, sizeof line - (size_t)n, fmt, ap);
    va_end(ap);
    gdkhost_log(level, line);
}

static void x_init_locked(void)
{
    HMODULE kb;
    const char* limit;
    if (g_x.initialised) return;
    g_x.initialised = 1;
    kb = GetModuleHandleW(L"kernelbase.dll");
    if (!kb) kb = GetModuleHandleW(L"kernel32.dll");
    if (kb) {
        g_x.va2 = (fn_virtual_alloc2)(void*)GetProcAddress(kb, "VirtualAlloc2");
        g_x.map3 = (fn_map_view3)(void*)GetProcAddress(kb, "MapViewOfFile3");
        g_x.unmap2 = (fn_unmap_view2)(void*)GetProcAddress(kb, "UnmapViewOfFile2");
    }
    g_x.frame_limit = (8192ull << 20) / GDKHOST_XPHYS_PAGE;
    limit = getenv("GDKHOST_XMEM_PHYS_LIMIT_MB");
    if (limit && *limit) {
        unsigned long long mb = strtoull(limit, NULL, 0);
        if (mb > 0) g_x.frame_limit = (mb << 20) / GDKHOST_XPHYS_PAGE;
    }
    g_x.stats.struct_size = (uint32_t)sizeof g_x.stats;
    g_x.stats.version = 1;
    if (!g_x.va2 || !g_x.map3 || !g_x.unmap2) {
        xlog(1, "placeholder APIs unavailable (VirtualAlloc2/MapViewOfFile3/"
                "UnmapViewOfFile2); physical-page mapping disabled");
    }
}

static void x_lock(void)
{
    AcquireSRWLockExclusive(&g_x.lock);
    x_init_locked();
}

static void x_unlock(void) { ReleaseSRWLockExclusive(&g_x.lock); }

/* ---------------------------------------------------------------- */
/* pointer validation                                               */
/* ---------------------------------------------------------------- */
static int range_ok(const void* p, SIZE_T bytes, int need_write)
{
    uintptr_t cur = (uintptr_t)p, end;
    if (!p) return 0;
    if (bytes == 0) return 1;
    end = cur + bytes;
    if (end < cur) return 0;
    while (cur < end) {
        MEMORY_BASIC_INFORMATION mbi;
        DWORD prot;
        if (VirtualQuery((LPCVOID)cur, &mbi, sizeof mbi) != sizeof mbi) return 0;
        if (mbi.State != MEM_COMMIT) return 0;
        prot = mbi.Protect & 0xFF;
        if (mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) return 0;
        if (need_write) {
            if (!(prot & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE |
                          PAGE_EXECUTE_WRITECOPY))) return 0;
        } else if (!(prot & (PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY |
                             PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE |
                             PAGE_EXECUTE_WRITECOPY))) {
            return 0;
        }
        cur = (uintptr_t)mbi.BaseAddress + mbi.RegionSize;
    }
    return 1;
}

/* ---------------------------------------------------------------- */
/* attribute decoding                                               */
/* ---------------------------------------------------------------- */
#ifndef MEM_RESERVE_PLACEHOLDER
#define MEM_RESERVE_PLACEHOLDER 0x00040000u
#endif
#ifndef MEM_REPLACE_PLACEHOLDER
#define MEM_REPLACE_PLACEHOLDER 0x00004000u
#endif
#ifndef GDKHOST_MEM_GRAPHICS
#define GDKHOST_MEM_GRAPHICS    0x10000000u
#endif

#define KNOWN_TYPE_BITS (MEM_COMMIT | MEM_RESERVE | MEM_TOP_DOWN | MEM_PHYSICAL | \
                         MEM_LARGE_PAGES | GDKHOST_MEM_4MB_PAGES | MEM_RESET | \
                         MEM_RESET_UNDO | MEM_WRITE_WATCH | \
                         MEM_RESERVE_PLACEHOLDER | MEM_REPLACE_PLACEHOLDER | \
                         GDKHOST_MEM_GRAPHICS)
#define KNOWN_PROTECT_BITS (0xFFu | PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE | \
                            GDKHOST_PAGE_GRAPHICS_MASK)

static uint32_t host_protect_for(uint32_t protect)
{
    uint32_t cpu = protect & 0xFFu;
    uint32_t extra = protect & PAGE_GUARD;
    switch (cpu) {
    case PAGE_NOACCESS:
    case PAGE_READONLY:
    case PAGE_READWRITE:
    case PAGE_WRITECOPY:
    case PAGE_EXECUTE:
    case PAGE_EXECUTE_READ:
    case PAGE_EXECUTE_READWRITE:
    case PAGE_EXECUTE_WRITECOPY:
        break;
    default:
        /* Console-only / combined protect bits (e.g. 0x283) -> PAGE_READWRITE. */
        cpu = PAGE_READWRITE;
        break;
    }
    return cpu | extra;
}

static uint8_t cache_for(uint32_t protect)
{
    if (protect & PAGE_NOCACHE) return 1;
    if (protect & PAGE_WRITECOMBINE) return 2;
    return 0;
}

static void fill_attr(gdkhost_xmem_xbox_attributes* a, void* base, SIZE_T size,
                      uint32_t type, uint64_t flags, uint32_t protect,
                      int placeholder)
{
    memset(a, 0, sizeof *a);
    a->struct_size = (uint32_t)sizeof *a;
    a->version = 1;
    a->base = base;
    a->size = size;
    a->allocation_type = type;
    a->protect = protect;
    a->xmem_flags = flags;
    a->host_protect = host_protect_for(protect);
    a->unknown_type_bits = type & ~(uint32_t)KNOWN_TYPE_BITS;
    a->unknown_protect_bits = protect & ~(uint32_t)KNOWN_PROTECT_BITS;
    a->placeholder = placeholder ? 1u : 0u;
}

/* ---------------------------------------------------------------- */
/* regions                                                          */
/* ---------------------------------------------------------------- */
static xregion* region_find(const void* p)
{
    uint32_t i;
    for (i = 0; i < g_x.region_count; i++) {
        xregion* r = &g_x.regions[i];
        if ((const uint8_t*)p >= r->base && (const uint8_t*)p < r->base + r->size)
            return r;
    }
    return NULL;
}

static void frame_unref(int64_t global)
{
    uint32_t c = (uint32_t)(global / GDKHOST_XPHYS_CHUNK_FRAMES);
    uint32_t i = (uint32_t)(global % GDKHOST_XPHYS_CHUNK_FRAMES);
    if (c < g_x.chunk_count && g_x.chunks[c]->maps[i]) g_x.chunks[c]->maps[i]--;
}

static void region_remove_at(uint32_t index)
{
    xregion* r = &g_x.regions[index];
    uint32_t s;
    for (s = 0; s < r->nslots; s++) {
        if (r->slots[s] >= 0) frame_unref(r->slots[s]);
    }
    free(r->slots);
    g_x.regions[index] = g_x.regions[g_x.region_count - 1];
    g_x.region_count--;
}

/* Drop records a guest VirtualFree has made stale (overlap with a fresh
 * reservation).  Their views, if any, were released by the OS with the
 * placeholder; only the bookkeeping remains. */
static void region_drop_overlaps(const uint8_t* base, SIZE_T size)
{
    uint32_t i = 0;
    while (i < g_x.region_count) {
        xregion* r = &g_x.regions[i];
        if (r->base < base + size && base < r->base + r->size) {
            xlog(1, "stale reservation record %p+0x%llx dropped (released by "
                    "the guest)", (void*)r->base, (unsigned long long)r->size);
            region_remove_at(i);
            continue;
        }
        i++;
    }
}

static xregion* region_add(uint8_t* base, SIZE_T size)
{
    xregion* r;
    if (g_x.region_count == g_x.region_cap) {
        uint32_t cap = g_x.region_cap ? g_x.region_cap * 2 : 16;
        xregion* grown = (xregion*)realloc(g_x.regions, cap * sizeof *grown);
        if (!grown) return NULL;
        g_x.regions = grown;
        g_x.region_cap = cap;
    }
    r = &g_x.regions[g_x.region_count];
    memset(r, 0, sizeof *r);
    r->nslots = (uint32_t)(size / GDKHOST_XPHYS_PAGE);
    r->slots = (int64_t*)malloc(sizeof(int64_t) * (r->nslots ? r->nslots : 1));
    if (!r->slots) return NULL;
    {
        uint32_t s;
        for (s = 0; s < r->nslots; s++) r->slots[s] = SLOT_PLACEHOLDER;
    }
    r->base = base;
    r->size = size;
    g_x.region_count++;
    return r;
}

/* Split so that [p, p+64K) is its own placeholder.  Splitting a placeholder
 * that is already exactly one slot fails; that is fine. */
static void split_slot(uint8_t* p)
{
    (void)VirtualFree(p, GDKHOST_XPHYS_PAGE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER);
}

/* Return a slot to a placeholder.  Returns 1 on success. */
static volatile LONG64 g_x_unmap_gen = 0;

static int slot_release(xregion* r, uint32_t s)
{
    uint8_t* p = r->base + (SIZE_T)s * GDKHOST_XPHYS_PAGE;
    if (r->slots[s] == SLOT_PLACEHOLDER) return 1;
    if (r->slots[s] == SLOT_PRIVATE) {
        if (!VirtualFree(p, GDKHOST_XPHYS_PAGE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER)) {
            xlog(0, "private slot %p could not return to a placeholder (error %lu)",
                 (void*)p, (unsigned long)GetLastError());
            return 0;
        }
    } else {
        if (!g_x.unmap2(GetCurrentProcess(), p, MEM_PRESERVE_PLACEHOLDER)) {
            xlog(0, "view at %p could not be unmapped (error %lu)", (void*)p,
                 (unsigned long)GetLastError());
            return 0;
        }
        frame_unref(r->slots[s]);
        g_x.stats.unmaps++;
    }
    r->slots[s] = SLOT_PLACEHOLDER;
    InterlockedIncrement64(&g_x_unmap_gen);
    return 1;
}

static void region_try_coalesce(xregion* r)
{
    uint32_t s;
    for (s = 0; s < r->nslots; s++) {
        if (r->slots[s] != SLOT_PLACEHOLDER) return;
    }
    if (r->nslots > 1) {
        (void)VirtualFree(r->base, r->size, MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS);
    }
}

/* ---------------------------------------------------------------- */
/* frames                                                           */
/* ---------------------------------------------------------------- */
static int chunk_grow(void)
{
    xphys_chunk* c;
    ULONG64 bytes = (ULONG64)GDKHOST_XPHYS_CHUNK_FRAMES * GDKHOST_XPHYS_PAGE;
    if (g_x.chunk_count >= GDKHOST_XPHYS_MAX_CHUNKS) return 0;
    c = (xphys_chunk*)calloc(1, sizeof *c);
    if (!c) return 0;
    c->section = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE,
                                    (DWORD)(bytes >> 32), (DWORD)bytes, NULL);
    if (!c->section) {
        xlog(0, "pagefile section for 64 MiB of frames failed (error %lu)",
             (unsigned long)GetLastError());
        free(c);
        return 0;
    }
    c->backing = (uint8_t*)MapViewOfFile(c->section, FILE_MAP_ALL_ACCESS, 0, 0,
                                         (SIZE_T)bytes);
    if (!c->backing) {
        xlog(0, "backing view failed (error %lu)", (unsigned long)GetLastError());
        CloseHandle(c->section);
        free(c);
        return 0;
    }
    g_x.chunks[g_x.chunk_count++] = c;
    g_x.stats.frames_total += GDKHOST_XPHYS_CHUNK_FRAMES;
    return 1;
}

/* On Xbox / Windows NT, PFNs are always 4 KiB page frame numbers, so each
 * 64 KiB physical page is 16 (0x10) PFNs apart and its low 4 bits are 0.
 * Titles (including target title) mask off or reuse the low 4 bits of 64 KiB PFNs. */
#define GDKHOST_XPHYS_PFN_STRIDE    16u

static int64_t pfn_to_global(uintptr_t pfn)
{
    uint64_t diff, g;
    if (pfn < GDKHOST_XPHYS_PFN_BASE) return -1;
    diff = (uint64_t)pfn - GDKHOST_XPHYS_PFN_BASE;
    if (diff & (GDKHOST_XPHYS_PFN_STRIDE - 1u)) return -1;
    g = diff / GDKHOST_XPHYS_PFN_STRIDE;
    if (g >= (uint64_t)g_x.chunk_count * GDKHOST_XPHYS_CHUNK_FRAMES) return -1;
    return (int64_t)g;
}

static int frame_allocated(int64_t g)
{
    uint32_t c = (uint32_t)(g / GDKHOST_XPHYS_CHUNK_FRAMES);
    uint32_t i = (uint32_t)(g % GDKHOST_XPHYS_CHUNK_FRAMES);
    return g_x.chunks[c]->state[i] != 0;
}

/* ================================================================ */
/* public                                                           */
/* ================================================================ */

void* GDKHOST_CALL gdkhost_xmem_alloc_default(gdkhost_size size, uint64_t attributes)
{
    return gdkhost_xmem_alloc(size, attributes);
}

void GDKHOST_CALL gdkhost_xmem_free_default(void* p, uint64_t attributes)
{
    gdkhost_xmem_free(p, attributes);
}

/* ---------------------------------------------------------------- */
/* guest allocation hooks (__XMemAllocationHooks__)                 */
/* ---------------------------------------------------------------- */
/* The guest exports a two-pointer block (+0x00 pAlloc, +0x08 pFree) that the
 * console's D3D12 allocates through.  The pointers are guest code already
 * running in this process, so they are called as plain C function pointers.
 * Nothing here allocates on the guest's behalf unless the hooks exist. */
typedef void* (*fn_guest_alloc)(uint64_t bytes, uint32_t attributes);
typedef void  (*fn_guest_free)(void* p, uint32_t attributes);

static void* volatile g_hook_alloc;
static void* volatile g_hook_free;
static volatile LONG g_hook_miss_logged;

void GDKHOST_CALL gdkhost_xmem_set_allocation_hooks(void* pAlloc, void* pFree)
{
    InterlockedExchangePointer((PVOID volatile*)&g_hook_free, pFree);
    InterlockedExchangePointer((PVOID volatile*)&g_hook_alloc, pAlloc);
    if (pAlloc || pFree) {
        xlog(1, "guest allocation hooks registered (pAlloc %p, pFree %p)", pAlloc,
             pFree);
    }
}

int GDKHOST_CALL gdkhost_xmem_have_allocation_hooks(void)
{
    return InterlockedCompareExchangePointer((PVOID volatile*)&g_hook_alloc, NULL,
                                             NULL) != NULL;
}

void* GDKHOST_CALL gdkhost_xmem_hook_alloc(uint64_t bytes, uint32_t attributes)
{
    fn_guest_alloc fn = (fn_guest_alloc)InterlockedCompareExchangePointer(
        (PVOID volatile*)&g_hook_alloc, NULL, NULL);
    if (fn) return fn(bytes, attributes);
    if (InterlockedExchange(&g_hook_miss_logged, 1) == 0) {
        xlog(2, "no guest allocation hooks; hook_alloc(0x%llx, 0x%08X) falls back "
                "to the host allocator (logged once)",
             (unsigned long long)bytes, attributes);
    }
    return gdkhost_xmem_alloc((gdkhost_size)bytes, (uint64_t)attributes);
}

void GDKHOST_CALL gdkhost_xmem_hook_free(void* p)
{
    fn_guest_free fn;
    if (!p) return;
    fn = (fn_guest_free)InterlockedCompareExchangePointer(
        (PVOID volatile*)&g_hook_free, NULL, NULL);
    if (fn) {
        fn(p, (uint32_t)GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
        return;
    }
    if (InterlockedExchange(&g_hook_miss_logged, 1) == 0) {
        xlog(2, "no guest allocation hooks; hook_free(%p) falls back to the host "
                "allocator (logged once)", p);
    }
    gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
}

/* Imported XMemAlloc/XMemFree: the console routes every caller through the
 * title's hooks (VIctory xmem.rs: "the title's general allocator, for
 * middleware too").  Bink2 allocated through the host allocator instead and
 * got NULL frame buffers. */
typedef void* (*fn_guest_alloc64)(gdkhost_size bytes, uint64_t attributes);
/* small open-addressed set of blocks the title hook allocated */
#define XMEM_OWNED_CAP 4096u
static void* g_owned[XMEM_OWNED_CAP];
static SRWLOCK g_owned_lock = SRWLOCK_INIT;
/* 1 when `ra` lies in a mapped image whose export name starts "Bink"
 * (Bink2Scarlett.dll is mapped privately, so it is not in the module list). */
static uintptr_t g_bink_base;
static int xmem_caller_is_bink(uintptr_t ra)
{
    MEMORY_BASIC_INFORMATION mbi;
    const unsigned char* ab;
    uint32_t lfanew, exp_rva, name_rva, img;
    if (g_bink_base) {
        if (ra >= g_bink_base && ra < g_bink_base + 0x100000u) return 1;
    }
    if (VirtualQuery((LPCVOID)ra, &mbi, sizeof mbi) != sizeof mbi || !mbi.AllocationBase) return 0;
    ab = (const unsigned char*)mbi.AllocationBase;
    if (ab[0] != 'M' || ab[1] != 'Z') return 0;
    lfanew = *(const uint32_t*)(ab + 0x3C);
    if (lfanew > 0x1000 || ab[lfanew] != 'P' || ab[lfanew + 1] != 'E') return 0;
    img = *(const uint32_t*)(ab + lfanew + 24 + 56);
    exp_rva = *(const uint32_t*)(ab + lfanew + 24 + 112);
    if (!exp_rva || exp_rva >= img) return 0;
    name_rva = *(const uint32_t*)(ab + exp_rva + 12);
    if (!name_rva || name_rva >= img) return 0;
    if (_strnicmp((const char*)(ab + name_rva), "Bink", 4) != 0) return 0;
    g_bink_base = (uintptr_t)ab;
    xlog(1, "XMemAlloc: Bink image at %p routes through the title hooks", (void*)ab);
    return 1;
}

static void xmem_title_owned_note(void* p)
{
    uint32_t h, k;
    if (!p) return;
    h = (uint32_t)(((uintptr_t)p >> 4) * 2654435761u) & (XMEM_OWNED_CAP - 1u);
    AcquireSRWLockExclusive(&g_owned_lock);
    for (k = 0; k < XMEM_OWNED_CAP; k++) {
        uint32_t i = (h + k) & (XMEM_OWNED_CAP - 1u);
        if (!g_owned[i] || g_owned[i] == (void*)1) { g_owned[i] = p; break; }
    }
    ReleaseSRWLockExclusive(&g_owned_lock);
}
static int xmem_title_owned_take(void* p)
{
    uint32_t h, k;
    int found = 0;
    h = (uint32_t)(((uintptr_t)p >> 4) * 2654435761u) & (XMEM_OWNED_CAP - 1u);
    AcquireSRWLockExclusive(&g_owned_lock);
    for (k = 0; k < XMEM_OWNED_CAP; k++) {
        uint32_t i = (h + k) & (XMEM_OWNED_CAP - 1u);
        if (!g_owned[i]) break;
        if (g_owned[i] == p) { g_owned[i] = (void*)1; found = 1; break; }
    }
    ReleaseSRWLockExclusive(&g_owned_lock);
    return found;
}
typedef void  (*fn_guest_free64)(void* p, uint64_t attributes);
void* GDKHOST_CALL gdkhost_xmem_alloc_title(gdkhost_size size, uint64_t attributes)
{
    static volatile LONG null_log = 0;
    /* Middleware only: the title's own XMemAlloc calls (return address in
     * the main image) keep the host allocator, which boot depends on. */
    uintptr_t ra = (uintptr_t)__builtin_return_address(0);
    HMODULE main = GetModuleHandleW(NULL);
    int use_hook = xmem_caller_is_bink(ra);
    fn_guest_alloc64 fn = !use_hook ? NULL : (fn_guest_alloc64)InterlockedCompareExchangePointer(
        (PVOID volatile*)&g_hook_alloc, NULL, NULL);
    void* p = fn ? fn(size, attributes) : gdkhost_xmem_alloc(size, attributes);
    (void)main;
    if (fn) xmem_title_owned_note(p);
    if (!p && InterlockedIncrement(&null_log) <= 16)
        xlog(1, "XMemAlloc(0x%llx, 0x%016llx) -> NULL (%s)", (unsigned long long)size,
             (unsigned long long)attributes, fn ? "title hook" : "host");
    return p;
}
void GDKHOST_CALL gdkhost_xmem_free_title(void* p, uint64_t attributes)
{
    fn_guest_free64 fn = (fn_guest_free64)InterlockedCompareExchangePointer(
        (PVOID volatile*)&g_hook_free, NULL, NULL);
    if (!p) return;
    /* free with whichever allocator produced the block */
    if (fn && xmem_title_owned_take(p)) { fn(p, attributes); return; }
    gdkhost_xmem_free(p, attributes);
}

static void ring_record(const gdkhost_xmem_xbox_attributes* a)
{
    g_x.ring[g_x.ring_next] = *a;
    g_x.ring_next = (g_x.ring_next + 1) % XATTR_RING;
    if (g_x.ring_used < XATTR_RING) g_x.ring_used++;
}

static void* commit_into_region(xregion* r, uint8_t* p, SIZE_T size, uint32_t prot)
{
    uint8_t* first = (uint8_t*)((uintptr_t)p & ~(uintptr_t)(GDKHOST_XPHYS_PAGE - 1));
    uint8_t* last = p + size;
    uint8_t* cur;
    if (last > r->base + r->size) {
        SetLastError(ERROR_INVALID_ADDRESS);
        return NULL;
    }
    for (cur = first; cur < last; cur += GDKHOST_XPHYS_PAGE) {
        uint32_t s = (uint32_t)((SIZE_T)(cur - r->base) / GDKHOST_XPHYS_PAGE);
        if (r->slots[s] == SLOT_PLACEHOLDER) {
            void* got;
            split_slot(cur);
            got = g_x.va2(GetCurrentProcess(), cur, GDKHOST_XPHYS_PAGE,
                          MEM_RESERVE | MEM_COMMIT | MEM_REPLACE_PLACEHOLDER, prot,
                          NULL, 0);
            if (got != cur) {
                xlog(0, "commit into placeholder %p failed (error %lu)", (void*)cur,
                     (unsigned long)GetLastError());
                return NULL;
            }
            r->slots[s] = SLOT_PRIVATE;
        } else if (r->slots[s] == SLOT_PRIVATE) {
            if (!VirtualAlloc(cur, GDKHOST_XPHYS_PAGE, MEM_COMMIT, prot)) return NULL;
        } else {
            DWORD old;
            (void)VirtualProtect(cur, GDKHOST_XPHYS_PAGE, prot, &old);
        }
    }
    return p;
}

/* Console GPU virtual addresses are 40 bits (1 TB), and the title passes its
 * CPU pointers to GPU-side code unchanged.  XboxBvhBuilder.dll refuses a
 * destination with higher bits ("DestAccelerationStructureData can not have
 * more than 40b of address set") and throws, ending the run; other 40-bit
 * packings break silently.  Every guest-visible reservation whose address the
 * title leaves to us is therefore placed in [4 GB, 1 TB).
 * GDKHOST_XMEM_ANY_VA=1 restores unconstrained placement. */
#define XMEM_VA_LOW   0x0000000100000000ull
#define XMEM_VA_HIGH  0x000000FFFFFFFFFFull

void* gdkhost__valloc40(SIZE_T size, ULONG type, ULONG prot, SIZE_T align)
{
    static int any = -1;
    MEM_ADDRESS_REQUIREMENTS req;
    MEM_EXTENDED_PARAMETER ext;
    void* p;
    static fn_virtual_alloc2 va2 = NULL;
    static volatile LONG va2_done = 0;
    if (any < 0) any = getenv("GDKHOST_XMEM_ANY_VA") ? 1 : 0;
    if (!va2_done) {
        HMODULE kb = GetModuleHandleW(L"kernelbase.dll");
        if (kb) va2 = (fn_virtual_alloc2)(void*)GetProcAddress(kb, "VirtualAlloc2");
        va2_done = 1;
    }
    if (!any && va2) {
        memset(&req, 0, sizeof req);
        memset(&ext, 0, sizeof ext);
        req.LowestStartingAddress = (PVOID)(uintptr_t)XMEM_VA_LOW;
        req.HighestEndingAddress = (PVOID)(uintptr_t)XMEM_VA_HIGH;
        req.Alignment = align;
        ext.Type = MemExtendedParameterAddressRequirements;
        ext.Pointer = &req;
        p = va2(GetCurrentProcess(), NULL, size, type & ~(ULONG)MEM_TOP_DOWN, prot, &ext, 1);
        if (p) return p;
        {
            static volatile LONG warn = 0;
            if (InterlockedIncrement(&warn) <= 8) {
                fprintf(stderr, "XMEM_VA40: no room below 1 TB for 0x%llx bytes (err %lu); "
                                "placing it anywhere\n",
                        (unsigned long long)size, (unsigned long)GetLastError());
                fflush(stderr);
            }
        }
    }
    if (va2 && align > 0x10000u) {
        memset(&req, 0, sizeof req);
        memset(&ext, 0, sizeof ext);
        req.Alignment = align;
        ext.Type = MemExtendedParameterAddressRequirements;
        ext.Pointer = &req;
        p = va2(GetCurrentProcess(), NULL, size, type & ~(ULONG)MEM_TOP_DOWN, prot, &ext, 1);
        if (p) return p;
    }
    if (type & MEM_RESERVE_PLACEHOLDER)
        return va2 ? va2(GetCurrentProcess(), NULL, size, type, prot, NULL, 0) : NULL;
    return VirtualAlloc(NULL, size, type, prot);
}

#define XMEM_64K_PAGES_TYPE   0x20400000u   /* MEM_LARGE_PAGES | MEM_PHYSICAL */
#define XMEM_GRAPHICS_NOACCESS 0x800u

/* Called with the lock held for a freshly added placeholder region. */
static void gpu_view_pair_locked(xregion* r, uint32_t type, uint32_t protect)
{
    uint32_t i;
    xregion* best = NULL;
    if ((type & XMEM_64K_PAGES_TYPE) != XMEM_64K_PAGES_TYPE || (type & MEM_COMMIT)) return;
    if (getenv("GDKHOST_NO_GPU_VIEW_ALIAS")) return;
    if (!(protect & XMEM_GRAPHICS_NOACCESS) || (protect & 0xFFu) != PAGE_NOACCESS) return;
    r->is_gpu_view = 1;
    /* most recent CPU view of the same size that has no GPU view yet */
    for (i = 0; i < g_x.region_count; i++) {
        xregion* c = &g_x.regions[i];
        if (c == r || c->is_gpu_view || c->gpu_peer || c->size != r->size) continue;
        if ((c->attr.allocation_type & XMEM_64K_PAGES_TYPE) != XMEM_64K_PAGES_TYPE) continue;
        if ((c->attr.protect & 0xFFu) == PAGE_NOACCESS) continue;
        if (!best || c->base > best->base) best = c;
    }
    if (best) {
        best->gpu_peer = r->base;
        xlog(0, "XMem: reservation %p (0x%llx bytes, GPU-only) is the GPU view of %p",
             (void*)r->base, (unsigned long long)r->size, (void*)best->base);
        fprintf(stderr, "XMEM_GPU_VIEW gpu=%p cpu=%p size=0x%llx\n", (void*)r->base,
                (void*)best->base, (unsigned long long)r->size);
        fflush(stderr);
    }
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_map_alias(
    uint64_t to_va, uint64_t from_va, uint64_t len, int repeat_first);

/* After a map/unmap of [va, va+len) succeeded (lock NOT held): reflect each
 * 64 KiB page of a CPU view into its paired GPU view. */
static void gpu_view_mirror(const void* va, SIZE_T len)
{
    uint8_t* p = (uint8_t*)((uintptr_t)va & ~(uintptr_t)(GDKHOST_XPHYS_PAGE - 1u));
    uint8_t* end = (uint8_t*)va + len;
    for (; p < end; p += GDKHOST_XPHYS_PAGE) {
        xregion* r;
        uint8_t* peer;
        int64_t g;
        x_lock();
        r = region_find(p);
        if (!r || !r->gpu_peer) { x_unlock(); continue; }
        peer = r->gpu_peer + (SIZE_T)(p - r->base);
        g = r->slots[(SIZE_T)(p - r->base) / GDKHOST_XPHYS_PAGE];
        {
            xregion* pr = region_find(r->gpu_peer);
            if (!pr || pr->base != r->gpu_peer || pr->size != r->size) {
                r->gpu_peer = NULL;   /* the GPU view was released */
                x_unlock();
                continue;
            }
        }
        x_unlock();
        if (!gdkhost_xmem_map_alias((uint64_t)(uintptr_t)peer,
                                    g >= 0 ? (uint64_t)(uintptr_t)p : 0u,
                                    GDKHOST_XPHYS_PAGE, 0)) {
            static volatile LONG warn = 0;
            if (InterlockedIncrement(&warn) <= 8) {
                fprintf(stderr, "XMEM_GPU_VIEW mirror failed cpu=%p gpu=%p err=%lu\n",
                        (void*)p, (void*)peer, (unsigned long)GetLastError());
                fflush(stderr);
            }
        }
    }
}

void* GDKHOST_CALL gdkhost_xmem_virtual_alloc(void* address, gdkhost_size size,
                                              uint32_t type, uint64_t xmem_flags,
                                              uint32_t protect)
{
    gdkhost_xmem_xbox_attributes attr;
    uint32_t prot = host_protect_for(protect);
    uint32_t host_type;
    void* result = NULL;
    int placeholder;

    if (size == 0) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return NULL;
    }
    x_lock();
    g_x.stats.virtual_allocs++;
    fill_attr(&attr, address, size, type, xmem_flags, protect, 0);
    if (attr.unknown_type_bits || attr.unknown_protect_bits) {
        g_x.stats.unknown_bits_seen |= 1u;
        xlog(1, "XMemVirtualAlloc unknown bits: type 0x%08X protect 0x%08X "
                "(raw type 0x%08X protect 0x%08X flags 0x%llX)",
             attr.unknown_type_bits, attr.unknown_protect_bits, type, protect,
             (unsigned long long)xmem_flags);
    }

    placeholder = ((type & (MEM_PHYSICAL | MEM_RESERVE_PLACEHOLDER)) != 0) &&
                  (type & MEM_RESERVE) && !(type & MEM_COMMIT) &&
                  !(type & MEM_REPLACE_PLACEHOLDER);

    /* MEM_REPLACE_PLACEHOLDER (e.g. 0x20406000) into a split placeholder:
     * keep the Win32 placeholder intact so XMemMapPhysicalPages can map views
     * into it, or commit it if MEM_COMMIT was also requested. */
    if (address && (type & MEM_REPLACE_PLACEHOLDER)) {
        xregion* r = region_find(address);
        if (r) {
            if (prot != PAGE_NOACCESS) r->attr.host_protect = prot;
            if (type & MEM_COMMIT) {
                result = commit_into_region(r, (uint8_t*)address, size, prot);
            } else {
                result = address;
            }
            goto done;
        }
    }

    /* MEM_COMMIT into one of our placeholder reservations. */
    if (address && (type & MEM_COMMIT) && !(type & MEM_RESERVE)) {
        xregion* r = region_find(address);
        if (r) {
            result = commit_into_region(r, (uint8_t*)address, size, prot);
            goto done;
        }
    }

    if (placeholder) {
        SIZE_T rounded = (size + GDKHOST_XPHYS_PAGE - 1) & ~(GDKHOST_XPHYS_PAGE - 1);
        xregion* r;
        if (!g_x.va2) {
            SetLastError(ERROR_NOT_SUPPORTED);
            goto done;
        }
        result = address
            ? g_x.va2(GetCurrentProcess(), address, rounded,
                      MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, NULL, 0)
            : gdkhost__valloc40(rounded, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, 0);
        if (!result) goto done;
        region_drop_overlaps((uint8_t*)result, rounded);
        r = region_add((uint8_t*)result, rounded);
        if (!r) {
            VirtualFree(result, 0, MEM_RELEASE);
            result = NULL;
            SetLastError(ERROR_NOT_ENOUGH_MEMORY);
            goto done;
        }
        fill_attr(&r->attr, result, rounded, type, xmem_flags, protect, 1);
        r->cache = cache_for(protect);
        r->gpu_peer = NULL;
        r->is_gpu_view = 0;
        g_x.stats.placeholders++;
        gpu_view_pair_locked(r, type, protect);
        goto done;
    }

    host_type = type & (MEM_COMMIT | MEM_RESERVE | MEM_TOP_DOWN | MEM_RESET |
                        MEM_RESET_UNDO | MEM_WRITE_WATCH);
    if (!address && (type & MEM_RESERVE) &&
        (type & (MEM_LARGE_PAGES | GDKHOST_MEM_4MB_PAGES)) && g_x.va2) {
        MEM_ADDRESS_REQUIREMENTS req;
        MEM_EXTENDED_PARAMETER ext;
        SIZE_T align = (type & GDKHOST_MEM_4MB_PAGES) ? (4u << 20) : (2u << 20);
        SIZE_T rounded = (size + 0xFFFF) & ~(SIZE_T)0xFFFF;
        memset(&req, 0, sizeof req);
        memset(&ext, 0, sizeof ext);
        req.Alignment = align;
        ext.Type = MemExtendedParameterAddressRequirements;
        ext.Pointer = &req;
        (void)ext;
        result = gdkhost__valloc40(rounded, host_type, prot, align);
        if (!result) {
            /* Fall back to the ordinary 64 KiB granularity. */
            result = gdkhost__valloc40(size, host_type, prot, 0);
        }
    } else if (!address) {
        result = gdkhost__valloc40(size, host_type, prot, 0);
    } else {
        result = VirtualAlloc(address, size, host_type, prot);
    }
    if (result && (type & MEM_COMMIT)) {
        static uint64_t g_va_sum = 0, g_va_next = 512ull << 20;
        g_va_sum += size;
        if (g_va_sum >= g_va_next) {
            fprintf(stderr, "MEM_AUDIT xmem_va: sum=%lluMB last=%lluMB chunks=%u(%uMB)\n",
                    (unsigned long long)(g_va_sum >> 20), (unsigned long long)(size >> 20),
                    g_x.chunk_count, g_x.chunk_count * 64u);
            fflush(stderr);
            g_va_next = g_va_sum + (512ull << 20);
        }
    }
    if (result && (type & MEM_RESERVE)) {
        attr.base = result;
        ring_record(&attr);
    }

done:
    if (!result) {
        DWORD err = GetLastError();
        g_x.stats.virtual_alloc_failures++;
        xlog(1, "XMemVirtualAlloc(%p, 0x%llx, 0x%08X, 0x%llX, 0x%08X) failed "
                "(error %lu)", address, (unsigned long long)size, type,
             (unsigned long long)xmem_flags, protect, (unsigned long)err);
        x_unlock();
        SetLastError(err);
        return NULL;
    }
    x_unlock();
    return result;
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_allocate_physical_pages(
    uint64_t flags, uintptr_t* count, uintptr_t* page_array)
{
    uintptr_t want, got = 0;
    uint32_t c;
    if (!count || !range_ok(count, sizeof *count, 1)) {
        xlog(1, "XMemAllocatePhysicalPages: bad count pointer");
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    want = *count;
    if (want == 0) return GDKHOST_TRUE;
    if (!page_array || !range_ok(page_array, want * sizeof *page_array, 1)) {
        xlog(1, "XMemAllocatePhysicalPages: bad page array (%p, %llu)",
             (void*)page_array, (unsigned long long)want);
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    x_lock();
    if (flags != GDKHOST_MEM_64K_PAGES) {
        xlog(1, "XMemAllocatePhysicalPages flags 0x%llX recorded (only 0x%X "
                "observed; 64 KiB frames are allocated regardless)",
             (unsigned long long)flags, GDKHOST_MEM_64K_PAGES);
    }
    if (g_x.stats.frames_allocated + want > g_x.frame_limit) {
        xlog(1, "XMemAllocatePhysicalPages(%llu): frame limit %llu reached",
             (unsigned long long)want, (unsigned long long)g_x.frame_limit);
        *count = 0;
        x_unlock();
        SetLastError(ERROR_NOT_ENOUGH_MEMORY);
        return GDKHOST_FALSE;
    }
    for (c = 0; got < want; c++) {
        uint32_t i;
        if (c == g_x.chunk_count && !chunk_grow()) break;
        for (i = 0; i < GDKHOST_XPHYS_CHUNK_FRAMES && got < want; i++) {
            xphys_chunk* ch = g_x.chunks[c];
            if (ch->state[i]) continue;
            ch->state[i] = 1;
            ch->maps[i] = 0;
            ch->cache[i] = 0;
            memset(ch->backing + (SIZE_T)i * GDKHOST_XPHYS_PAGE, 0, GDKHOST_XPHYS_PAGE);
            page_array[got++] = GDKHOST_XPHYS_PFN_BASE +
                                ((uintptr_t)c * GDKHOST_XPHYS_CHUNK_FRAMES + i) *
                                GDKHOST_XPHYS_PFN_STRIDE;
        }
    }
    if (got < want) {
        uintptr_t k;
        for (k = 0; k < got; k++) {
            int64_t g = pfn_to_global(page_array[k]);
            g_x.chunks[g / GDKHOST_XPHYS_CHUNK_FRAMES]->state[g % GDKHOST_XPHYS_CHUNK_FRAMES] = 0;
            page_array[k] = 0;
        }
        *count = 0;
        xlog(0, "XMemAllocatePhysicalPages(%llu): out of section memory",
             (unsigned long long)want);
        x_unlock();
        SetLastError(ERROR_NOT_ENOUGH_MEMORY);
        return GDKHOST_FALSE;
    }
    g_x.stats.frames_allocated += got;
    g_x.stats.frame_allocs += got;
    xlog(2, "XMemAllocatePhysicalPages(flags=0x%llX, want=%llu -> got=%llu, pfn0=0x%llX)",
         (unsigned long long)flags, (unsigned long long)want, (unsigned long long)got,
         (unsigned long long)(got ? page_array[0] : 0));
    x_unlock();
    return GDKHOST_TRUE;
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_free_physical_pages(uintptr_t count,
                                                           const uintptr_t* page_array)
{
    uintptr_t k;
    if (count == 0) return GDKHOST_TRUE;
    if (!page_array || !range_ok(page_array, count * sizeof *page_array, 0)) {
        xlog(1, "XMemFreePhysicalPages: bad page array (%p, %llu)",
             (const void*)page_array, (unsigned long long)count);
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    x_lock();
    /* validate everything first: nothing is freed on a bad request */
    for (k = 0; k < count; k++) {
        int64_t g = pfn_to_global(page_array[k]);
        uintptr_t j;
        if (g < 0 || !frame_allocated(g)) {
            g_x.stats.free_failures++;
            xlog(1, "XMemFreePhysicalPages: frame 0x%llX is %s (double free or "
                    "foreign frame); nothing freed",
                 (unsigned long long)page_array[k], g < 0 ? "unknown" : "not allocated");
            x_unlock();
            SetLastError(ERROR_INVALID_PARAMETER);
            return GDKHOST_FALSE;
        }
        for (j = 0; j < k; j++) {
            if (page_array[j] == page_array[k]) {
                g_x.stats.free_failures++;
                xlog(1, "XMemFreePhysicalPages: frame 0x%llX listed twice; nothing freed",
                     (unsigned long long)page_array[k]);
                x_unlock();
                SetLastError(ERROR_INVALID_PARAMETER);
                return GDKHOST_FALSE;
            }
        }
    }
    for (k = 0; k < count; k++) {
        int64_t g = pfn_to_global(page_array[k]);
        xphys_chunk* ch = g_x.chunks[g / GDKHOST_XPHYS_CHUNK_FRAMES];
        uint32_t i = (uint32_t)(g % GDKHOST_XPHYS_CHUNK_FRAMES);
        if (ch->maps[i]) {
            uint32_t r;
            for (r = 0; r < g_x.region_count; r++) {
                uint32_t s;
                for (s = 0; s < g_x.regions[r].nslots; s++) {
                    if (g_x.regions[r].slots[s] == g) slot_release(&g_x.regions[r], s);
                }
                region_try_coalesce(&g_x.regions[r]);
            }
        }
        ch->state[i] = 0;
        ch->maps[i] = 0;
    }
    g_x.stats.frames_allocated -= count;
    g_x.stats.frame_frees += count;
    x_unlock();
    return GDKHOST_TRUE;
}

void* GDKHOST_CALL gdkhost_xmem_map_physical_pages(void* virtual_address,
                                                   uintptr_t count,
                                                   const uintptr_t* page_array)
{
    uint8_t* va = (uint8_t*)virtual_address;
    xregion* r = NULL;
    uint32_t first, s;
    uintptr_t k;
    DWORD err = ERROR_INVALID_PARAMETER;

    if (count == 0 && va) {
        return virtual_address;
    }
    if (!va || ((uintptr_t)va & (GDKHOST_XPHYS_PAGE - 1))) {
        xlog(1, "XMemMapPhysicalPages(%p, %llu): address not 64 KiB aligned or "
                "empty request", virtual_address, (unsigned long long)count);
        SetLastError(ERROR_INVALID_PARAMETER);
        return NULL;
    }
    if (page_array && !range_ok(page_array, count * sizeof *page_array, 0)) {
        xlog(1, "XMemMapPhysicalPages: bad page array %p", (const void*)page_array);
        SetLastError(ERROR_INVALID_PARAMETER);
        return NULL;
    }
    /* Read pfn0 only after the array proved readable: the pointer may be a
     * guest fault address and must not be dereferenced before validation. */
    xlog(2, "XMemMapPhysicalPages(va=%p, count=%llu, pfn0=0x%llX)",
         virtual_address, (unsigned long long)count,
         (unsigned long long)(page_array ? page_array[0] : 0));
    x_lock();
    if (!g_x.map3 || !g_x.unmap2) { err = ERROR_NOT_SUPPORTED; goto fail; }
    r = region_find(va);
    if (!r || va + count * GDKHOST_XPHYS_PAGE > r->base + r->size) {
        xlog(1, "XMemMapPhysicalPages(%p, %llu): not inside one mappable "
                "reservation", virtual_address, (unsigned long long)count);
        err = ERROR_INVALID_ADDRESS;
        goto fail;
    }
    first = (uint32_t)((SIZE_T)(va - r->base) / GDKHOST_XPHYS_PAGE);

    if (!page_array) {
        for (s = first; s < first + count; s++) {
            if (!slot_release(r, s)) { err = GetLastError(); goto fail; }
        }
        region_try_coalesce(r);
        x_unlock();
        gpu_view_mirror(virtual_address, (SIZE_T)count * GDKHOST_XPHYS_PAGE);
        return virtual_address;
    }

    for (k = 0; k < count; k++) {
        int64_t g = pfn_to_global(page_array[k]);
        xphys_chunk* ch;
        uint32_t i;
        if (g < 0 || !frame_allocated(g)) {
            xlog(1, "XMemMapPhysicalPages: frame 0x%llX is not allocated",
                 (unsigned long long)page_array[k]);
            goto fail;
        }
        ch = g_x.chunks[g / GDKHOST_XPHYS_CHUNK_FRAMES];
        i = (uint32_t)(g % GDKHOST_XPHYS_CHUNK_FRAMES);
        if (ch->maps[i] && ch->cache[i] != r->cache) {
            /* XMemMapPhysicalPages requires a frame's existing views to share
             * one cache attribute; aliasing with a different attribute is a
             * documented error, not something the host may paper over. */
            xlog(1, "XMemMapPhysicalPages: frame 0x%llX is already mapped with "
                    "cache %u, refusing cache %u",
                 (unsigned long long)page_array[k], ch->cache[i], r->cache);
            err = ERROR_INVALID_PARAMETER;
            goto fail;
        }
    }

    /* Map contiguous physical runs with one view instead of one view per 64 KiB
     * page.  A run needs consecutive PFNs inside one 64 MiB chunk and
     * consecutive destination slots; the destination placeholders are coalesced
     * into one run-sized placeholder first.  Any failure falls back to the
     * original per-page path, so a title that unmaps/splits individual pages
     * keeps working. */
    for (k = 0; k < count;) {
        int64_t g0 = pfn_to_global(page_array[k]);
        uint32_t chunk_index = (uint32_t)(g0 / GDKHOST_XPHYS_CHUNK_FRAMES);
        xphys_chunk* ch = g_x.chunks[chunk_index];
        uint32_t i0 = (uint32_t)(g0 % GDKHOST_XPHYS_CHUNK_FRAMES);
        uint32_t s0 = first + (uint32_t)k;
        uint32_t run = 1u, j;
        DWORD map_prot = (r->attr.host_protect == PAGE_NOACCESS) ? PAGE_READWRITE : r->attr.host_protect;
        uint8_t* run_va = r->base + (SIZE_T)s0 * GDKHOST_XPHYS_PAGE;
        void* got;
        int all_same = (r->slots[s0] == g0);
        /* Keep one 64 KiB view per slot so slot_release() / partial unmaps /
         * scatter remaps never hit ERROR_INVALID_ADDRESS (487) on interior pages
         * of a coalesced MapViewOfFile3 span. */
        (void)0;
        if (all_same) { k += run; continue; }
        for (j = 0; j < run; j++) {
            if (!slot_release(r, s0 + j)) { err = GetLastError(); goto fail; }
        }
        if (run > 1u) {
            /* Split the run out of a larger placeholder, or merge a run of
             * per-page placeholders, so MapViewOfFile3 sees exactly one
             * run-sized placeholder. */
            if (!VirtualFree(run_va, (SIZE_T)run * GDKHOST_XPHYS_PAGE,
                             MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) &&
                !VirtualFree(run_va, (SIZE_T)run * GDKHOST_XPHYS_PAGE,
                             MEM_RELEASE | MEM_COALESCE_PLACEHOLDERS)) {
                run = 1u; /* the placeholders could not be merged: map one page */
            }
        }
        if (run == 1u) split_slot(run_va);
        got = g_x.map3(ch->section, GetCurrentProcess(), run_va,
                       (ULONG64)i0 * GDKHOST_XPHYS_PAGE,
                       (SIZE_T)run * GDKHOST_XPHYS_PAGE,
                       MEM_REPLACE_PLACEHOLDER, map_prot, NULL, 0);
        if (got != run_va && run > 1u) {
            /* The run view failed; split the placeholder back and retry page by
             * page so a single bad page cannot fail the whole mapping. */
            for (j = 0; j < run; j++) {
                uint8_t* pv = run_va + (SIZE_T)j * GDKHOST_XPHYS_PAGE;
                int64_t gj = g0 + (int64_t)j;
                void* pg;
                split_slot(pv);
                pg = g_x.map3(ch->section, GetCurrentProcess(), pv,
                              (ULONG64)(i0 + j) * GDKHOST_XPHYS_PAGE,
                              GDKHOST_XPHYS_PAGE, MEM_REPLACE_PLACEHOLDER,
                              map_prot, NULL, 0);
                if (pg != pv) {
                    err = GetLastError();
                    xlog(0, "MapViewOfFile3 for frame 0x%llX at %p failed (error %lu)",
                         (unsigned long long)page_array[k + j], (void*)pv, (unsigned long)err);
                    goto fail;
                }
                r->slots[s0 + j] = gj;
                ch->maps[i0 + j]++;
                ch->cache[i0 + j] = r->cache;
                g_x.stats.maps++;
            }
            k += run;
            continue;
        }
        if (got != run_va) {
            err = GetLastError();
            xlog(0, "MapViewOfFile3 for frame 0x%llX at %p failed (error %lu)",
                 (unsigned long long)page_array[k], (void*)run_va, (unsigned long)err);
            goto fail;
        }
        for (j = 0; j < run; j++) {
            r->slots[s0 + j] = g0 + (int64_t)j;
            ch->maps[i0 + j]++;
            ch->cache[i0 + j] = r->cache;
            g_x.stats.maps++;
        }
        k += run;
    }
    x_unlock();
    gpu_view_mirror(virtual_address, (SIZE_T)count * GDKHOST_XPHYS_PAGE);
    return virtual_address;

fail:
    g_x.stats.map_failures++;
    fprintf(stderr, "XMemMapPhysicalPages FAIL: va=%p count=%llu pfn0=0x%llX r=%p err=%lu\n",
            virtual_address, (unsigned long long)count,
            (unsigned long long)(page_array ? page_array[0] : 0),
            (void*)r, (unsigned long)err);
    fflush(stderr);
    x_unlock();
    SetLastError(err);
    return NULL;
}

/* One resolved scatter entry: the reservation and the 64 KiB slot in it. */
typedef struct xscatter_slot {
    xregion* region;
    uint32_t slot;
} xscatter_slot;

gdkhost_bool GDKHOST_CALL gdkhost_xmem_map_physical_pages_scatter(
    void* const* virtual_address_array, uintptr_t count,
    const uintptr_t* page_array)
{
    xscatter_slot local[16];
    xscatter_slot* targets = local;
    uintptr_t k;
    DWORD err = ERROR_INVALID_PARAMETER;

    if (!virtual_address_array ||
        count > (SIZE_T)(-1) / sizeof *virtual_address_array ||
        !range_ok(virtual_address_array, count * sizeof *virtual_address_array, 0)) {
        xlog(1, "XMemMapPhysicalPagesScatter: bad virtual address array %p "
                "(%llu entries)", (const void*)virtual_address_array,
             (unsigned long long)count);
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    if (count == 0) return GDKHOST_TRUE;
    if (page_array &&
        (count > (SIZE_T)(-1) / sizeof *page_array ||
         !range_ok(page_array, count * sizeof *page_array, 0))) {
        xlog(1, "XMemMapPhysicalPagesScatter: bad page array %p",
             (const void*)page_array);
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    {
        static volatile LONG scat_log = 0;
        if (InterlockedIncrement(&scat_log) <= 10 || count >= 16) {
            xlog(2, "XMemMapPhysicalPagesScatter(count=%llu, va0=%p, va1=%p, pfn0=0x%llX, pfn1=0x%llX)",
                 (unsigned long long)count,
                 virtual_address_array[0], count > 1 ? virtual_address_array[1] : NULL,
                 (unsigned long long)(page_array ? page_array[0] : 0),
                 (unsigned long long)(page_array && count > 1 ? page_array[1] : 0));
        }
    }
    if (count > GDKHOST_COUNTOF(local)) {
        targets = (xscatter_slot*)malloc(count * sizeof *targets);
        if (!targets) {
            xlog(0, "XMemMapPhysicalPagesScatter(%llu): no room for the request",
                 (unsigned long long)count);
            SetLastError(ERROR_NOT_ENOUGH_MEMORY);
            return GDKHOST_FALSE;
        }
    }

    x_lock();
    if (!g_x.map3 || !g_x.unmap2) { err = ERROR_NOT_SUPPORTED; goto fail; }

    /* Resolve every address first: a rejected request maps nothing. */
    for (k = 0; k < count; k++) {
        uint8_t* va = (uint8_t*)virtual_address_array[k];
        xregion* r;
        uint32_t s;
        uintptr_t j;
        if (!va || ((uintptr_t)va & (GDKHOST_XPHYS_PAGE - 1))) {
            xlog(1, "XMemMapPhysicalPagesScatter: entry %llu address %p is NULL "
                    "or not 64 KiB aligned", (unsigned long long)k, (void*)va);
            err = ERROR_INVALID_PARAMETER;
            goto fail;
        }
        r = region_find(va);
        if (!r || va + GDKHOST_XPHYS_PAGE > r->base + r->size) {
            xlog(1, "XMemMapPhysicalPagesScatter: entry %llu address %p is not "
                    "inside one mappable reservation",
                 (unsigned long long)k, (void*)va);
            err = ERROR_INVALID_ADDRESS;
            goto fail;
        }
        s = (uint32_t)((SIZE_T)(va - r->base) / GDKHOST_XPHYS_PAGE);
        for (j = 0; j < k; j++) {
            if (targets[j].region == r && targets[j].slot == s) {
                xlog(1, "XMemMapPhysicalPagesScatter: address %p listed twice; "
                        "nothing mapped", (void*)va);
                err = ERROR_INVALID_PARAMETER;
                goto fail;
            }
        }
        targets[k].region = r;
        targets[k].slot = s;
    }

    /* Validate every frame before changing a slot.  A zero entry is the
     * documented "unmap this address" case, not a frame number (frame numbers
     * start at GDKHOST_XPHYS_PFN_BASE). */
    if (page_array) {
        for (k = 0; k < count; k++) {
            int64_t g;
            xphys_chunk* ch;
            uint32_t i;
            if (page_array[k] == 0) continue;
            g = pfn_to_global(page_array[k]);
            if (g < 0 || !frame_allocated(g)) {
                xlog(1, "XMemMapPhysicalPagesScatter: frame 0x%llX is not "
                        "allocated; nothing mapped",
                     (unsigned long long)page_array[k]);
                err = ERROR_INVALID_PARAMETER;
                goto fail;
            }
            ch = g_x.chunks[g / GDKHOST_XPHYS_CHUNK_FRAMES];
            i = (uint32_t)(g % GDKHOST_XPHYS_CHUNK_FRAMES);
            if (ch->maps[i] && ch->cache[i] != targets[k].region->cache) {
                /* Same rule as the single-range form: a frame's views must
                 * share one cache attribute. */
                xlog(1, "XMemMapPhysicalPagesScatter: frame 0x%llX is already "
                        "mapped with cache %u, refusing cache %u",
                     (unsigned long long)page_array[k], ch->cache[i],
                     targets[k].region->cache);
                err = ERROR_INVALID_PARAMETER;
                goto fail;
            }
        }
    }

    for (k = 0; k < count; k++) {
        xregion* r = targets[k].region;
        uint32_t s = targets[k].slot;
        uint8_t* va = r->base + (SIZE_T)s * GDKHOST_XPHYS_PAGE;
        int64_t g;
        xphys_chunk* ch;
        uint32_t i;
        void* got;

        if (!page_array || page_array[k] == 0) {
            if (!slot_release(r, s)) { err = GetLastError(); goto fail; }
            continue;
        }
        g = pfn_to_global(page_array[k]);
        if (r->slots[s] == g) continue;
        if (!slot_release(r, s)) { err = GetLastError(); goto fail; }
        ch = g_x.chunks[g / GDKHOST_XPHYS_CHUNK_FRAMES];
        i = (uint32_t)(g % GDKHOST_XPHYS_CHUNK_FRAMES);
        split_slot(va);
        {
            DWORD map_prot = (r->attr.host_protect == PAGE_NOACCESS) ? PAGE_READWRITE : r->attr.host_protect;
            got = g_x.map3(ch->section, GetCurrentProcess(), va,
                           (ULONG64)i * GDKHOST_XPHYS_PAGE, GDKHOST_XPHYS_PAGE,
                           MEM_REPLACE_PLACEHOLDER, map_prot, NULL, 0);
        }
        if (got != va) {
            err = GetLastError();
            xlog(0, "MapViewOfFile3 for frame 0x%llX at %p failed (error %lu)",
                 (unsigned long long)page_array[k], (void*)va, (unsigned long)err);
            goto fail;
        }
        r->slots[s] = g;
        ch->maps[i]++;
        ch->cache[i] = r->cache;
        g_x.stats.maps++;
    }

    /* Coalesce each reservation once, so a fully unmapped one can be released
     * by the guest's own VirtualFree, as with the single-range form. */
    for (k = 0; k < count; k++) {
        uintptr_t j;
        int seen = 0;
        for (j = 0; j < k; j++) {
            if (targets[j].region == targets[k].region) { seen = 1; break; }
        }
        if (!seen) region_try_coalesce(targets[k].region);
    }

    x_unlock();
    for (k = 0; k < count; k++) {
        if (virtual_address_array[k])
            gpu_view_mirror(virtual_address_array[k], GDKHOST_XPHYS_PAGE);
    }
    if (targets != local) free(targets);
    return GDKHOST_TRUE;

fail:
    g_x.stats.map_failures++;
    fprintf(stderr, "XMemMapPhysicalPagesScatter FAIL: count=%llu err=%lu\n",
            (unsigned long long)count, (unsigned long)err);
    fflush(stderr);
    x_unlock();
    if (targets != local) free(targets);
    SetLastError(err);
    return GDKHOST_FALSE;
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_write_physical(
    const uintptr_t* page_array, uint64_t page_offset,
    const void* data, size_t size)
{
    size_t off, n_pages, k, done = 0;
    const uint8_t* src = (const uint8_t*)data;

    if (size == 0) return GDKHOST_TRUE;
    if (!page_array || !data) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    off = (size_t)(page_offset & (GDKHOST_XPHYS_PAGE - 1u));
    n_pages = (off + size + GDKHOST_XPHYS_PAGE - 1u) / GDKHOST_XPHYS_PAGE;
    if (!range_ok(page_array, n_pages * sizeof *page_array, 0)) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }

    x_lock();
    for (k = 0; k < n_pages; k++) {
        int64_t g = pfn_to_global(page_array[k]);
        if (g < 0 || !frame_allocated(g)) {
            x_unlock();
            SetLastError(ERROR_INVALID_PARAMETER);
            return GDKHOST_FALSE;
        }
    }
    for (k = 0; k < n_pages && done < size; k++) {
        int64_t g = pfn_to_global(page_array[k]);
        xphys_chunk* ch = g_x.chunks[g / GDKHOST_XPHYS_CHUNK_FRAMES];
        uint32_t i = (uint32_t)(g % GDKHOST_XPHYS_CHUNK_FRAMES);
        size_t page_off = (k == 0) ? off : 0;
        size_t avail = GDKHOST_XPHYS_PAGE - page_off;
        size_t take = (size - done < avail) ? (size - done) : avail;
        memcpy(ch->backing + (SIZE_T)i * GDKHOST_XPHYS_PAGE + page_off,
               src + done, take);
        done += take;
    }
    x_unlock();
    return GDKHOST_TRUE;
}

uint64_t GDKHOST_CALL gdkhost_xmem_unmap_generation(void)
{
    return (uint64_t)InterlockedCompareExchange64(&g_x_unmap_gen, 0, 0);
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_map_alias(
    uint64_t to_va, uint64_t from_va, uint64_t len, int repeat_first)
{
    uint8_t* dst_base = (uint8_t*)(uintptr_t)to_va;
    uint8_t* src_base = (uint8_t*)(uintptr_t)from_va;
    xregion* dst_r;
    xregion* src_r = NULL;
    uint32_t dst_first, src_first = 0, n_pages, k;
    DWORD map_prot;

    if (len == 0) return GDKHOST_TRUE;
    if (!dst_base || (to_va & (GDKHOST_XPHYS_PAGE - 1u)) ||
        (len & (GDKHOST_XPHYS_PAGE - 1u)) ||
        (from_va && (from_va & (GDKHOST_XPHYS_PAGE - 1u)))) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return GDKHOST_FALSE;
    }
    n_pages = (uint32_t)(len / GDKHOST_XPHYS_PAGE);

    x_lock();
    if (!g_x.map3 || !g_x.unmap2) {
        x_unlock();
        SetLastError(ERROR_NOT_SUPPORTED);
        return GDKHOST_FALSE;
    }
    dst_r = region_find(dst_base);
    if (!dst_r || dst_base + len > dst_r->base + dst_r->size) {
        x_unlock();
        SetLastError(ERROR_INVALID_ADDRESS);
        return GDKHOST_FALSE;
    }
    dst_first = (uint32_t)((SIZE_T)(dst_base - dst_r->base) / GDKHOST_XPHYS_PAGE);

    if (from_va == 0) {
        for (k = 0; k < n_pages; k++) {
            if (!slot_release(dst_r, dst_first + k)) {
                DWORD err = GetLastError();
                x_unlock();
                SetLastError(err);
                return GDKHOST_FALSE;
            }
        }
        region_try_coalesce(dst_r);
        x_unlock();
        return GDKHOST_TRUE;
    }

    src_r = region_find(src_base);
    if (!src_r ||
        src_base + (repeat_first ? GDKHOST_XPHYS_PAGE : (SIZE_T)len) > src_r->base + src_r->size) {
        x_unlock();
        SetLastError(ERROR_INVALID_ADDRESS);
        return GDKHOST_FALSE;
    }
    src_first = (uint32_t)((SIZE_T)(src_base - src_r->base) / GDKHOST_XPHYS_PAGE);
    map_prot = (dst_r->attr.host_protect == PAGE_NOACCESS) ? PAGE_READWRITE : dst_r->attr.host_protect;

    for (k = 0; k < n_pages; k++) {
        uint32_t ss = src_first + (repeat_first ? 0u : k);
        uint32_t ds = dst_first + k;
        int64_t g = src_r->slots[ss];
        xphys_chunk* ch;
        uint32_t i;
        uint8_t* va;
        void* got;

        if (g < 0 || !frame_allocated(g)) {
            x_unlock();
            SetLastError(ERROR_INVALID_PARAMETER);
            return GDKHOST_FALSE;
        }
        if (dst_r->slots[ds] == g) continue;
        if (!slot_release(dst_r, ds)) {
            DWORD err = GetLastError();
            x_unlock();
            SetLastError(err);
            return GDKHOST_FALSE;
        }
        ch = g_x.chunks[g / GDKHOST_XPHYS_CHUNK_FRAMES];
        i = (uint32_t)(g % GDKHOST_XPHYS_CHUNK_FRAMES);
        va = dst_r->base + (SIZE_T)ds * GDKHOST_XPHYS_PAGE;
        split_slot(va);
        got = g_x.map3(ch->section, GetCurrentProcess(), va,
                       (ULONG64)i * GDKHOST_XPHYS_PAGE, GDKHOST_XPHYS_PAGE,
                       MEM_REPLACE_PLACEHOLDER, map_prot, NULL, 0);
        if (got != va) {
            DWORD err = GetLastError();
            fprintf(stderr, "gdkhost_xmem_map_alias FAIL: to=%p from=%p err=%lu\n",
                    (void*)va, (void*)(src_r->base + (SIZE_T)ss * GDKHOST_XPHYS_PAGE),
                    (unsigned long)err);
            fflush(stderr);
            x_unlock();
            SetLastError(err);
            return GDKHOST_FALSE;
        }
        dst_r->slots[ds] = g;
        ch->maps[i]++;
        ch->cache[i] = dst_r->cache;
        g_x.stats.maps++;
    }
    x_unlock();
    return GDKHOST_TRUE;
}

int32_t GDKHOST_CALL gdkhost_xmem_transfer_memory(uint32_t kind, uint64_t bytes)
{
    x_lock();
    g_x.stats.transfers++;
    g_x.stats.transfer_bytes += bytes;
    g_x.stats.last_transfer_kind = kind;
    x_unlock();
    xlog(2, "XMemTransferMemory(kind %u, 0x%llx bytes) recorded as a budget "
            "transfer; no memory moved (OBSERVED shape, ASSUMED return 0)",
         kind, (unsigned long long)bytes);
    return 0;
}

gdkhost_bool GDKHOST_CALL gdkhost_xmem_xbox_query(const void* address,
                                                  gdkhost_xmem_xbox_attributes* out)
{
    gdkhost_bool found = GDKHOST_FALSE;
    xregion* r;
    uint32_t k;
    if (!address || !out) return GDKHOST_FALSE;
    x_lock();
    r = region_find(address);
    if (r) {
        *out = r->attr;
        found = GDKHOST_TRUE;
    } else {
        for (k = 0; k < g_x.ring_used; k++) {
            const gdkhost_xmem_xbox_attributes* a = &g_x.ring[k];
            if ((const uint8_t*)address >= (const uint8_t*)a->base &&
                (const uint8_t*)address < (const uint8_t*)a->base + a->size) {
                *out = *a;
                found = GDKHOST_TRUE;
            }
        }
    }
    x_unlock();
    return found;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xmem_xbox_get_stats(gdkhost_xmem_xbox_stats* stats)
{
    if (!stats) return GDKHOST_E_POINTER;
    x_lock();
    *stats = g_x.stats;
    x_unlock();
    return GDKHOST_S_OK;
}

void* GDKHOST_CALL gdkhost_xmem_frame_pointer(uintptr_t frame)
{
    void* p = NULL;
    int64_t g;
    x_lock();
    g = pfn_to_global(frame);
    if (g >= 0 && frame_allocated(g)) {
        p = g_x.chunks[g / GDKHOST_XPHYS_CHUNK_FRAMES]->backing +
            (SIZE_T)(g % GDKHOST_XPHYS_CHUNK_FRAMES) * GDKHOST_XPHYS_PAGE;
    }
    x_unlock();
    return p;
}
