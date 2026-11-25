/* gdkhost/xmem.h -- clean-room host replacement for xmem.dll.
 *
 * WHAT IS RECOVERED (public Microsoft documentation, 2026-11)
 * ------------------------------------------------------------
 *   PVOID XMemAlloc(SIZE_T Size, ULONGLONG Attributes);
 *   VOID  XMemFree(PVOID Address, ULONGLONG Attributes);
 *   BOOL  XMemVirtualQuery(HANDLE Process, PVOID Address,
 *                          PXMEM_BASIC_INFORMATION Buffer);
 *   BOOL  XMemGetWorkingSetStatistics(DWORD WorkingSetFlags,
 *                                     PXMEM_WORKING_SET_STATISTICS Statistics);
 *
 * The 64-bit Attributes parameter is confirmed by the public
 * XMEMALLOC_ROUTINE/XMemFreeDefault pages and by Microsoft's DirectXTex /
 * Xbox-GDK-Samples (MAKE_XALLOC_ATTRIBUTES).
 *
 * WHAT IS RECOVERED FROM THE SHIPPED MIDDLEWARE (static analysis only)
 * -------------------------------------------------------------------
 *   - XMemVirtualQuery's result buffer is 0x40 bytes.  The BVH builder
 *     zeroes exactly 0x30+0x10 bytes and reads State at +0x20, Protect at
 *     +0x24 and a GPU-access word at +0x30.  That prefix is the Windows
 *     MEMORY_BASIC_INFORMATION layout extended with an Xbox word.
 *   - The two shipped XALLOC attribute words decode coherently with the
 *     public Xbox One ERA union: 0xA8004000 (FSR4/ACO staging) and
 *     0x05E50000 (Bink/RAD heap).  See extract/xmem-2026-11-21.
 *
 * WHAT IS STILL NDA / AWAITING THE EXE
 * ------------------------------------
 *   - The numeric values of the GDK XALLOC_MEMTYPE_* names and the exact
 *     XMEM_BASIC_INFORMATION / XMEM_WORKING_SET_STATISTICS field names.
 *     The layouts here are source-compatible, not binary-compatible with
 *     Microsoft's xmem.lib.  Never hand these to a prebuilt binary.
 *   - Which attribute words the title EXE itself passes.
 *
 * CONSEQUENCE
 * -----------
 * Allocations whose decoded memory type is a GRAPHICS_* type are backed by
 * a D3D12 buffer.  The returned pointer is the CPU mapping of a staging
 * mirror (or of a CPU-visible custom heap where ReBAR permits).  A registry
 * maps the CPU range to the ID3D12Resource and its GPU virtual address, so
 * XMemVirtualQuery answers "GPU-readable" truthfully and a D3D layer can
 * translate a pointer to a resource plus offset.  Flush/refresh copy between
 * the CPU mirror and the GPU resource; see gdkhost_xmem_gpu_flush().
 *
 * Windows cannot guarantee a GPU VA below 4 GiB.  GDKHOST_XMEM_ALLOC_LOW4G
 * verifies the driver-assigned VA after creation and fails honestly with
 * GDKHOST_XMEM_ERR_NO_LOW4G instead of pretending.
 */
#ifndef GDKHOST_XMEM_H
#define GDKHOST_XMEM_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ================================================================== */
/* 1. Recovered console XALLOC_ATTRIBUTES (64-bit)                     */
/* ================================================================== */
/* Layout: public Xbox One ERA header + Windows-Durango community header
 * agree on the bit positions.  The GDK adds a sixth MAKE_XALLOC_ATTRIBUTES
 * parameter (public samples pass 0) whose bit is not needed by either
 * shipped word.  Every field below is evidenced by both shipped words:
 *
 *   bits  0..13  ObjectType   (14)   0 in both shipped words
 *   bits 14..15  PageSize      (2)   0=4K, 1=64K, 2=4M
 *   bits 16..23  AllocatorId   (8)   Bink=0xE5 (middleware range), FSR=0
 *   bits 24..28  Alignment     (5)   log2(bytes); 0=any/default
 *   bits 29..32  MemoryType    (4)   0=HEAP, 1..6=GRAPHICS, 7..9=PHYSICAL
 *   bits 33..63  reserved     (31)   zero in both shipped words
 *
 * The FSR word's Alignment=8 is 256 bytes, which is exactly the size
 * rounding performed at its call site.  The Bink word's Alignment=5 is
 * 32 bytes, a normal RAD heap block alignment.
 */
#define GDKHOST_XALLOC_ATTR_OBJECT_TYPE_SHIFT   0
#define GDKHOST_XALLOC_ATTR_OBJECT_TYPE_MASK    0x0000000000003FFFull

#define GDKHOST_XALLOC_ATTR_PAGE_SIZE_SHIFT     14
#define GDKHOST_XALLOC_ATTR_PAGE_SIZE_MASK      0x000000000000C000ull

#define GDKHOST_XALLOC_ATTR_ALLOCATOR_ID_SHIFT  16
#define GDKHOST_XALLOC_ATTR_ALLOCATOR_ID_MASK   0x0000000000FF0000ull

#define GDKHOST_XALLOC_ATTR_ALIGNMENT_SHIFT     24
#define GDKHOST_XALLOC_ATTR_ALIGNMENT_MASK      0x000000001F000000ull

#define GDKHOST_XALLOC_ATTR_MEMORY_TYPE_SHIFT   29
#define GDKHOST_XALLOC_ATTR_MEMORY_TYPE_MASK    0x00000001E0000000ull

#define GDKHOST_XALLOC_ATTR_RESERVED_SHIFT      33
#define GDKHOST_XALLOC_ATTR_RESERVED_MASK       0xFFFFFFFE00000000ull

#define GDKHOST_XALLOC_ATTR_KNOWN_MASK \
    (GDKHOST_XALLOC_ATTR_OBJECT_TYPE_MASK | \
     GDKHOST_XALLOC_ATTR_PAGE_SIZE_MASK | \
     GDKHOST_XALLOC_ATTR_ALLOCATOR_ID_MASK | \
     GDKHOST_XALLOC_ATTR_ALIGNMENT_MASK | \
     GDKHOST_XALLOC_ATTR_MEMORY_TYPE_MASK)

/* Page size enum (public Xbox One ERA header). */
#define GDKHOST_XALLOC_PAGESIZE_4KB   0u
#define GDKHOST_XALLOC_PAGESIZE_64KB  1u
#define GDKHOST_XALLOC_PAGESIZE_4MB   2u

/* Memory type enum (public Xbox One ERA header).  The GDK keeps the numeric
 * range and gives the graphics family longer names; see the shipped sample
 * XALLOC_MEMTYPE_GRAPHICS_WRITECOMBINE_GPU_READONLY (DirectXTex) and
 * XALLOC_MEMTYPE_GRAPHICS_SHADER_CACHEABLE_NONCOHERENT (HlslCompile). */
#define GDKHOST_XALLOC_MEMTYPE_HEAP        0u
#define GDKHOST_XALLOC_MEMTYPE_GRAPHICS_1  1u
#define GDKHOST_XALLOC_MEMTYPE_GRAPHICS_2  2u
#define GDKHOST_XALLOC_MEMTYPE_GRAPHICS_3  3u
#define GDKHOST_XALLOC_MEMTYPE_GRAPHICS_4  4u
#define GDKHOST_XALLOC_MEMTYPE_GRAPHICS_5  5u
#define GDKHOST_XALLOC_MEMTYPE_GRAPHICS_6  6u
#define GDKHOST_XALLOC_MEMTYPE_PHYSICAL_1  7u
#define GDKHOST_XALLOC_MEMTYPE_PHYSICAL_2  8u
#define GDKHOST_XALLOC_MEMTYPE_PHYSICAL_3  9u

#define GDKHOST_XALLOC_MEMTYPE_GRAPHICS_MIN 1u
#define GDKHOST_XALLOC_MEMTYPE_GRAPHICS_MAX 6u

/* Allocator ID classes (public XALLOC_ALLOCATOR_IDS page). */
#define GDKHOST_XALLOC_ALLOCATOR_GAME_MIN        0u
#define GDKHOST_XALLOC_ALLOCATOR_GAME_MAX        127u
#define GDKHOST_XALLOC_ALLOCATOR_PLATFORM_MIN    128u
#define GDKHOST_XALLOC_ALLOCATOR_PLATFORM_MAX    191u
#define GDKHOST_XALLOC_ALLOCATOR_MIDDLEWARE_MIN  192u
#define GDKHOST_XALLOC_ALLOCATOR_MIDDLEWARE_MAX  255u

/* The two attribute words that the shipped middleware passes. */
#define GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING  0x00000000A8004000ull
#define GDKHOST_XMEM_ATTRIBUTE_BINK_RAD_HEAP     0x0000000005E50000ull

/* Exact alignment bytes for a decoded code.  0 means "any/default". */
#define GDKHOST_XALLOC_ALIGNMENT_BYTES(code) \
    ((code) == 0u ? (uint64_t)0 : ((uint64_t)1 << (code)))

/* Build a console-layout attribute word.  alignment_bytes must be a power
 * of two or 0; page size uses GDKHOST_XALLOC_PAGESIZE_*. */
GDKHOST_API uint64_t GDKHOST_CALL gdkhost_xalloc_make_attributes(
    uint32_t allocator_id, uint32_t memory_type, uint32_t page_size,
    uint64_t alignment_bytes, uint32_t object_type);

/* Decoded console attribute word.  All fields are read-only output. */
typedef struct gdkhost_xalloc_decoded {
    uint64_t raw;
    uint32_t object_type;
    uint32_t page_size_code;       /* 0..2 */
    uint64_t page_size_bytes;      /* 4096 / 65536 / 4194304 */
    uint32_t allocator_id;         /* 0..255 */
    uint32_t allocator_class;      /* 0=game 1=platform 2=middleware */
    uint32_t alignment_code;       /* 0..31 */
    uint64_t alignment_bytes;      /* 0 = any/default, else 1<<code */
    uint32_t memory_type;          /* 0..9 */
    uint32_t gpu_visible;          /* 1 for GRAPHICS_1..GRAPHICS_6 */
    uint32_t cpu_visible;          /* 1 for HEAP + GRAPHICS (console) */
    uint32_t reserved_bits_nonzero;/* 1 if bits 33..63 are set */
    uint32_t is_known_word;        /* 1 for the two shipped words */
    const char* memory_type_name;  /* static string, never NULL */
    const char* allocator_class_name;
} gdkhost_xalloc_decoded;

/* Decode a word with the recovered console layout.  Returns GDKHOST_TRUE
 * even when reserved bits are set (the caller can inspect
 * reserved_bits_nonzero); returns GDKHOST_FALSE only for a NULL output. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xalloc_decode(
    uint64_t attributes, gdkhost_xalloc_decoded* out);

/* ================================================================== */
/* 2. Host-only attribute encoding (kept for existing gdk-host code)   */
/* ================================================================== */
/* This is NOT the console layout.  It carries a "GH" magic tag in the high
 * reserved bits so a console word is never misdecoded.  New port code
 * should prefer gdkhost_xalloc_make_attributes() / console words. */
#define GDKHOST_XALLOC_ALLOCATOR_ID_MASK   0x00000000000000FFull
#define GDKHOST_XALLOC_ALLOCATOR_ID(v)     ((uint64_t)((v) & 0xFFu))

#define GDKHOST_XALLOC_POOL_SHIFT          8
#define GDKHOST_XALLOC_POOL_MASK           0x0000000000000F00ull
#define GDKHOST_XALLOC_POOL(v)             (((uint64_t)((v) & 0xFu)) << GDKHOST_XALLOC_POOL_SHIFT)

#define GDKHOST_XMEM_POOL_DEFAULT          0u
#define GDKHOST_XMEM_POOL_TITLE            1u
#define GDKHOST_XMEM_POOL_PHYSICAL         2u /* accounting only */
#define GDKHOST_XMEM_POOL_VIRTUAL          3u /* accounting only */
#define GDKHOST_XMEM_POOL_SYSTEM           4u /* accounting only */
#define GDKHOST_XMEM_POOL_TOOLS            5u /* accounting only */
#define GDKHOST_XMEM_POOL_GRAPHICS         6u /* accounting only */

#define GDKHOST_XALLOC_PAGESIZE_SHIFT      12
#define GDKHOST_XALLOC_PAGESIZE_MASK       0x000000000000F000ull
#define GDKHOST_XALLOC_PAGESIZE(v)         (((uint64_t)((v) & 0xFu)) << GDKHOST_XALLOC_PAGESIZE_SHIFT)

#define GDKHOST_XMEM_PAGESIZE_DEFAULT      0u
#define GDKHOST_XMEM_PAGESIZE_4K           1u
#define GDKHOST_XMEM_PAGESIZE_64K          2u
#define GDKHOST_XMEM_PAGESIZE_2M           3u
#define GDKHOST_XMEM_PAGESIZE_16M          4u

#define GDKHOST_XALLOC_ALIGNMENT_SHIFT     16
#define GDKHOST_XALLOC_ALIGNMENT_MASK      0x00000000000F0000ull
#define GDKHOST_XALLOC_ALIGNMENT(v)        (((uint64_t)((v) & 0xFu)) << GDKHOST_XALLOC_ALIGNMENT_SHIFT)

#define GDKHOST_XMEM_ALIGN_DEFAULT         0u /* 64 KiB */
#define GDKHOST_XMEM_ALIGN_4K              1u
#define GDKHOST_XMEM_ALIGN_16K             2u
#define GDKHOST_XMEM_ALIGN_64K             3u
#define GDKHOST_XMEM_ALIGN_256K            4u
#define GDKHOST_XMEM_ALIGN_1M              5u
#define GDKHOST_XMEM_ALIGN_4M              6u
#define GDKHOST_XMEM_ALIGN_16M             7u
#define GDKHOST_XMEM_ALIGN_64M             8u
#define GDKHOST_XMEM_ALIGN_256M            9u

#define GDKHOST_XALLOC_MEMTYPE_SHIFT       20
#define GDKHOST_XALLOC_MEMTYPE_MASK        0x000000000FF00000ull
#define GDKHOST_XALLOC_MEMTYPE(v)          (((uint64_t)((v) & 0xFFu)) << GDKHOST_XALLOC_MEMTYPE_SHIFT)

#define GDKHOST_XMEM_MEMTYPE_DEFAULT       0u
#define GDKHOST_XMEM_MEMTYPE_CACHEABLE     1u
#define GDKHOST_XMEM_MEMTYPE_WRITECOMBINE  2u
#define GDKHOST_XMEM_MEMTYPE_GPU_READONLY  3u
#define GDKHOST_XMEM_MEMTYPE_UNCACHED      4u

#define GDKHOST_XALLOC_PROTECT_SHIFT       28
#define GDKHOST_XALLOC_PROTECT_MASK        0x00000000F0000000ull
#define GDKHOST_XALLOC_PROTECT(v)          (((uint64_t)((v) & 0xFu)) << GDKHOST_XALLOC_PROTECT_SHIFT)

#define GDKHOST_XMEM_PROTECT_READWRITE     0u
#define GDKHOST_XMEM_PROTECT_READONLY      1u
#define GDKHOST_XMEM_PROTECT_NOACCESS      2u
#define GDKHOST_XMEM_PROTECT_EXECUTE_READ  3u
#define GDKHOST_XMEM_PROTECT_EXECUTE_RW    4u

#define GDKHOST_XALLOC_FLAG_ZERO           (1ull << 32)
#define GDKHOST_XALLOC_FLAG_LARGE_PAGES    (1ull << 33)
#define GDKHOST_XALLOC_FLAG_COMMIT_ONLY    (1ull << 34)

#define GDKHOST_XALLOC_MAGIC_SHIFT         48
#define GDKHOST_XALLOC_MAGIC_MASK          0xFFFF000000000000ull
#define GDKHOST_XALLOC_MAGIC               0x4748ull /* "GH" */
#define GDKHOST_XALLOC_MAGIC_BITS \
    (((uint64_t)GDKHOST_XALLOC_MAGIC) << GDKHOST_XALLOC_MAGIC_SHIFT)

#define GDKHOST_XALLOC_KNOWN_MASK \
    (GDKHOST_XALLOC_ALLOCATOR_ID_MASK | GDKHOST_XALLOC_POOL_MASK | \
     GDKHOST_XALLOC_PAGESIZE_MASK | GDKHOST_XALLOC_ALIGNMENT_MASK | \
     GDKHOST_XALLOC_MEMTYPE_MASK | GDKHOST_XALLOC_PROTECT_MASK | \
     GDKHOST_XALLOC_FLAG_ZERO | GDKHOST_XALLOC_FLAG_LARGE_PAGES | \
     GDKHOST_XALLOC_FLAG_COMMIT_ONLY | GDKHOST_XALLOC_MAGIC_MASK)

#define GDKHOST_MAKE_XALLOC_ATTRIBUTES(allocator, flags, memtype, pagesize, alignment) \
    (GDKHOST_XALLOC_MAGIC_BITS | GDKHOST_XALLOC_ALLOCATOR_ID(allocator) | \
     (uint64_t)(flags) | GDKHOST_XALLOC_MEMTYPE(memtype) | \
     GDKHOST_XALLOC_PAGESIZE(pagesize) | GDKHOST_XALLOC_ALIGNMENT(alignment))

/* ================================================================== */
/* 3. Allocation                                                      */
/* ================================================================== */
#define GDKHOST_XMEM_ATTRIBUTE_DEFAULT  ((uint64_t)0)

/* Host-only allocation flags for gdkhost_xmem_alloc_ex(). */
#define GDKHOST_XMEM_ALLOC_LOW4G          0x00000001u
#define GDKHOST_XMEM_ALLOC_FORCE_CPU      0x00000002u
#define GDKHOST_XMEM_ALLOC_REQUIRE_GPU    0x00000004u
#define GDKHOST_XMEM_ALLOC_FORCE_STAGING  0x00000008u

/* Allocate at least Size bytes.  A console word whose reserved bits are
 * zero is decoded with the recovered layout.  A GRAPHICS_* word creates a
 * D3D12-backed allocation when the GPU layer is available. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_alloc(gdkhost_size size,
                                                  uint64_t attributes);

/* Explicit alignment, power of two, 4 KiB .. 256 MiB. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_alloc_aligned(gdkhost_size size,
                                                          gdkhost_size alignment,
                                                          uint64_t attributes);

/* Extended form with the host flags above. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_alloc_ex(gdkhost_size size,
                                                     gdkhost_size alignment,
                                                     uint64_t attributes,
                                                     uint32_t flags);

/* Free a pointer returned by gdkhost_xmem_alloc*().  NULL is a no-op. */
GDKHOST_API void GDKHOST_CALL gdkhost_xmem_free(void* p, uint64_t attributes);
/* XMemAlloc / XMemFree as the console serves them to every importer
 * (middleware such as Bink included): through the title's
 * __XMemAllocationHooks__ when it has them, else the host allocator. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_alloc_title(gdkhost_size size, uint64_t attributes);
GDKHOST_API void GDKHOST_CALL gdkhost_xmem_free_title(void* p, uint64_t attributes);

/* ================================================================== */
/* 3b. Guest allocation hooks (__XMemAllocationHooks__)                */
/* ================================================================== */
/* The guest executable exports a two-pointer block (+0x00 pAlloc,
 * +0x08 pFree) that the console's D3D12 allocates through; the title never
 * calls XMemSetAllocationHooks, so the loader reads the block and registers
 * it here.  pAlloc is void* (uint64_t bytes, uint32_t attributes), pFree is
 * void (void* p).  Passing NULL for both unregisters. */
GDKHOST_API void GDKHOST_CALL gdkhost_xmem_set_allocation_hooks(void* pAlloc,
                                                                void* pFree);
GDKHOST_API int GDKHOST_CALL gdkhost_xmem_have_allocation_hooks(void);

/* Route one allocation through the guest hooks when registered, otherwise
 * through gdkhost_xmem_alloc()/gdkhost_xmem_free().  NULL-safe; the first
 * fallback is logged once. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_hook_alloc(uint64_t bytes,
                                                       uint32_t attributes);
GDKHOST_API void GDKHOST_CALL gdkhost_xmem_hook_free(void* p);

/* ================================================================== */
/* 4. Error reporting                                                 */
/* ================================================================== */
#define GDKHOST_XMEM_OK                 0
#define GDKHOST_XMEM_ERR_INVALID_SIZE   1
#define GDKHOST_XMEM_ERR_INVALID_ALIGN  2
#define GDKHOST_XMEM_ERR_OUT_OF_MEMORY  3
#define GDKHOST_XMEM_ERR_FOREIGN_POINTER 4
#define GDKHOST_XMEM_ERR_DOUBLE_FREE    5
#define GDKHOST_XMEM_ERR_PROTECT        6
#define GDKHOST_XMEM_ERR_LARGE_PAGES    7
#define GDKHOST_XMEM_ERR_NOT_OWNED      8
#define GDKHOST_XMEM_ERR_PSAPI          9
#define GDKHOST_XMEM_ERR_NO_GPU_DEVICE  10
#define GDKHOST_XMEM_ERR_GPU_FAILED     11
#define GDKHOST_XMEM_ERR_BUDGET         12
#define GDKHOST_XMEM_ERR_NO_LOW4G       13
#define GDKHOST_XMEM_ERR_NOT_GPU_VISIBLE 14
#define GDKHOST_XMEM_ERR_FREED          15
#define GDKHOST_XMEM_ERR_GPU_STATE      16

GDKHOST_API int GDKHOST_CALL gdkhost_xmem_last_error(void);
GDKHOST_API const char* GDKHOST_CALL gdkhost_xmem_error_string(int error);

/* ================================================================== */
/* 5. Statistics                                                      */
/* ================================================================== */
typedef struct gdkhost_xmem_stats {
    uint32_t struct_size;
    uint32_t version;
    uint64_t live_bytes;
    uint64_t peak_bytes;
    uint64_t total_allocations;
    uint64_t failed_allocations;
    uint64_t live_blocks;
    uint64_t reserved_bytes;
    uint64_t committed_bytes;
    uint64_t large_page_allocations;
    uint64_t pool_bytes[8];
    /* version 2: GPU-backed allocations */
    uint64_t gpu_live_bytes;
    uint64_t gpu_peak_bytes;
    uint64_t gpu_allocations;
    uint64_t gpu_frees;
    uint64_t gpu_failed_allocations;
    uint64_t gpu_budget_bytes;
    uint64_t gpu_budget_used;
    uint64_t gpu_low4g_allocations;
    uint64_t gpu_low4g_failures;
    uint64_t gpu_staging_bytes;
    uint64_t gpu_cpu_visible_allocations;
} gdkhost_xmem_stats;

#define GDKHOST_XMEM_STATS_VERSION 2u

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_get_stats(
    gdkhost_xmem_stats* out);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_reset_stats(void);

/* ================================================================== */
/* 6. XMemVirtualQuery analogue                                       */
/* ================================================================== */
/* The first 0x40 bytes follow the layout observed in XboxBvhBuilder.dll:
 *
 *   0x00 BaseAddress            0x20 State
 *   0x08 AllocationBase         0x24 Protect
 *   0x10 AllocationProtect      0x28 Type
 *   0x14 PageSize               0x2c AllocatorId
 *   0x18 RegionSize             0x30 GpuAccess (bit0 read, bit1 write)
 *                               0x34 MemoryType
 *                               0x38 Attributes (raw word)
 *
 * gdkhost_xmem_virtual_query (the console ABI, also exported as
 * XMemVirtualQuery) reads nothing from the buffer and writes exactly 0x40
 * bytes, so a console-sized buffer is never overrun.  Call
 * gdkhost_xmem_virtual_query_ex with buffer_size = sizeof(*buffer) to receive
 * the host extension (is_owned, GPU VA/resource and so on). */
typedef struct gdkhost_xmem_basic_information {
    void*    base_address;
    void*    allocation_base;
    uint32_t allocation_protect;
    uint32_t page_size;
    gdkhost_size region_size;
    uint32_t state;
    uint32_t protect;
    uint32_t type;
    uint32_t allocator_id;
    uint32_t gpu_access;
    uint32_t memory_type;
    uint64_t attributes;

    /* Host extension; only written by gdkhost_xmem_virtual_query_ex when
     * buffer_size >= sizeof(*this). struct_size/version are outputs. */
    uint32_t struct_size;
    uint32_t version;
    uint32_t is_owned;
    uint32_t pool;
    uint64_t gpu_va;
    void*    gpu_resource;
    uint64_t offset_in_resource;
    uint64_t gpu_size;
    uint32_t gpu_backend;
    uint32_t low4g_ok;
    uint32_t is_gpu_visible;
    uint32_t reserved;
} gdkhost_xmem_basic_information;

#define GDKHOST_XMEM_BASIC_INFORMATION_VERSION 2u
#define GDKHOST_XMEM_BASIC_INFO_CONSOLE_SIZE   0x40u

/* GPU access bits in gdkhost_xmem_basic_information.gpu_access. */
#define GDKHOST_XMEM_GPU_ACCESS_READ   0x00000001u
#define GDKHOST_XMEM_GPU_ACCESS_WRITE  0x00000002u
#define GDKHOST_XMEM_GPU_ACCESS_BOTH   0x00000003u

/* Process may be NULL or the current process pseudo-handle.  A remote
 * process handle is not supported (ERROR_INVALID_HANDLE).  Freed XMem
 * memory is rejected with GDKHOST_XMEM_ERR_FREED. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_virtual_query(
    gdkhost_handle process, const void* address,
    gdkhost_xmem_basic_information* buffer);
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_virtual_query_ex(
    gdkhost_handle process, const void* address,
    gdkhost_xmem_basic_information* buffer, size_t buffer_size);

/* ================================================================== */
/* 7. XMemGetWorkingSetStatistics analogue                            */
/* ================================================================== */
#define GDKHOST_XMEM_WORKING_SET_TITLE        0x00000001u
#define GDKHOST_XMEM_WORKING_SET_TOOLS        0x00000002u
#define GDKHOST_XMEM_WORKING_SET_STACK        0x00000004u
#define GDKHOST_XMEM_WORKING_SET_KERNEL_POOL  0x00000008u
#define GDKHOST_XMEM_WORKING_SET_CPU_PTE      0x00000010u
#define GDKHOST_XMEM_WORKING_SET_ALL          0x0000001Fu

/* The shipped FSR4 upscaler calls with 0x20000001.  Bit 0 is treated as
 * TITLE; bit 29 is unknown and preserved in flags_used. */
#define GDKHOST_XMEM_WORKING_SET_FSR4_OBSERVED 0x20000001u

#define GDKHOST_XMEM_WS_HAVE_PROCESS          0x00000001u
#define GDKHOST_XMEM_WS_HAVE_TITLE_ARENA      0x00000002u
#define GDKHOST_XMEM_WS_HAVE_LIMIT            0x00000004u
#define GDKHOST_XMEM_WS_HAVE_GPU              0x00000008u

/* The first 0x10 bytes are the part FSR4 reads: it loads the qword at +0x08
 * (WorkingSetSize) before and after an allocation and charges the delta.
 * Keep that offset.
 *
 * Console buffer size.  The observed call sites reserve 0x90 bytes of stack
 * for the out parameter, and the recovered field set ends at cpu_pte
 * (+0x78..+0x7F), so the console-visible structure is 0x80 bytes.  Everything
 * from flags_used (+0x80) onward is a host extension.  The console ABI
 * function therefore writes exactly 0x80 bytes; writing the 0xC0-byte host
 * struct into a 0x80-byte guest buffer was a stack overrun. */
#define GDKHOST_XMEM_WORKING_SET_CONSOLE_SIZE 0x80u

typedef struct gdkhost_xmem_working_set_statistics {
    uint32_t struct_size;
    uint32_t version;

    uint64_t working_set_size;       /* process working set (+0x08) */
    uint64_t peak_working_set_size;
    uint64_t pagefile_usage;
    uint64_t peak_pagefile_usage;
    uint64_t page_fault_count;

    uint64_t title_working_set;      /* this layer's live requested bytes */
    uint64_t title_commit;
    uint64_t title_peak;

    uint64_t total_commit_limit;
    uint64_t total_commit_used;
    uint64_t available_commit;

    uint64_t tools_working_set;
    uint64_t stack_working_set;
    uint64_t kernel_pool;
    uint64_t cpu_pte;

    uint32_t flags_used;
    uint32_t partitions_available;
    uint32_t reserved0;
    uint32_t reserved1;

    /* version 2: GPU-backed allocations, charged separately and included in
     * working_set_size because the pages are resident in this process. */
    uint64_t title_gpu_bytes;
    uint64_t title_gpu_peak;
    uint64_t title_gpu_budget;
    uint64_t title_gpu_budget_used;
    uint64_t gpu_allocations;
    uint64_t gpu_low4g_failures;
} gdkhost_xmem_working_set_statistics;

#define GDKHOST_XMEM_WORKING_SET_STATISTICS_VERSION 2u

/* Console ABI: writes exactly GDKHOST_XMEM_WORKING_SET_CONSOLE_SIZE (0x80)
 * bytes and never past the guest buffer.  Reads only the two tag words at
 * +0x00 (both inside the console prefix) to reject a malformed host request. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_get_working_set_statistics(
    uint32_t working_set_flags,
    gdkhost_xmem_working_set_statistics* statistics);

/* Bounded form.  Writes min(buffer_size, sizeof(struct)) bytes and fails with
 * GDKHOST_XMEM_ERR_NOT_OWNED when buffer_size < 0x80.  A buffer_size of at
 * least sizeof(struct) additionally receives the host extension fields and is
 * validated against struct_size/version. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_get_working_set_statistics_ex(
    uint32_t working_set_flags,
    gdkhost_xmem_working_set_statistics* statistics,
    size_t buffer_size);

/* ================================================================== */
/* 8. GPU backing registry (D3D12)                                    */
/* ================================================================== */
#define GDKHOST_XMEM_GPU_BACKEND_NONE        0u
#define GDKHOST_XMEM_GPU_BACKEND_STAGING     1u /* default heap + CPU mirror */
#define GDKHOST_XMEM_GPU_BACKEND_CPU_VISIBLE 2u /* custom ReBAR heap */

typedef struct gdkhost_xmem_gpu_info {
    uint32_t struct_size;
    uint32_t version;
    void*    cpu_address;
    uint64_t size;
    uint64_t gpu_va;             /* VA of the first byte at cpu_address */
    void*    resource;           /* ID3D12Resource* */
    void*    staging_resource;   /* ID3D12Resource* upload mirror (or NULL) */
    uint64_t gpu_offset;         /* offset of the allocation in the resource */
    uint64_t cpu_offset;         /* offset in the CPU mapping */
    uint64_t resource_size;
    uint64_t staging_size;
    uint32_t backend;
    uint32_t gpu_readable;
    uint32_t gpu_writable;
    uint32_t cpu_visible;
    uint32_t resident;
    uint32_t low4g_requested;
    uint32_t low4g_ok;
    uint32_t current_state;      /* D3D12_RESOURCE_STATES mirror */
    uint32_t memory_type;
    uint32_t allocator_id;
    uint64_t attributes;
} gdkhost_xmem_gpu_info;

#define GDKHOST_XMEM_GPU_INFO_VERSION 1u

typedef struct gdkhost_xmem_gpu_device {
    uint32_t struct_size;
    uint32_t version;
    uint32_t device_created_by_layer;
    uint32_t is_uma;
    uint32_t max_gpu_va_bits_per_resource;
    uint32_t max_gpu_va_bits_per_process;
    uint32_t cpu_visible_heaps_supported;
    uint32_t cpu_visible_allocations;
    uint32_t staging_allocations;
    uint32_t low4g_allocations;
    uint32_t low4g_failures;
    uint32_t reserved;
    char     description[128];
} gdkhost_xmem_gpu_device;

#define GDKHOST_XMEM_GPU_DEVICE_INFO_VERSION 1u

/* Install a caller-owned ID3D12Device*.  Pass NULL to let the layer create a
 * hardware device on first use.  Returns S_OK, or E_INVALIDARG. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_init(void* device);
GDKHOST_API void GDKHOST_CALL gdkhost_xmem_gpu_shutdown(void);
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_gpu_available(void);

/* Auto-init defaults to on when host backends are enabled.  Disable it to
 * make a GRAPHICS_* allocation fail with GDKHOST_XMEM_ERR_NO_GPU_DEVICE. */
GDKHOST_API void GDKHOST_CALL gdkhost_xmem_gpu_set_auto_init(gdkhost_bool on);

/* Registry lookup.  address may point anywhere inside the allocation. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_get_info(
    const void* address, gdkhost_xmem_gpu_info* out);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_resolve(
    const void* address, void** resource, uint64_t* gpu_va,
    uint64_t* offset_in_resource);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_device_info(
    gdkhost_xmem_gpu_device* out);

/* Copy CPU writes to the GPU resource (allocation-relative range; 0,0 means
 * the whole allocation).  For the staging backend this copies only the pages
 * the CPU dirtied (MEM_WRITE_WATCH + GetWriteWatch), falling back to a
 * whole-allocation copy when the watch is unavailable.  No-op for a
 * CPU-visible custom heap. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_flush(
    void* address, gdkhost_size size);

/* Flush the dirty pages of every staging allocation.  This is the commit
 * point for a D3D12 ExecuteCommandLists hook: call it immediately before
 * executing the list so the GPU sees every CPU write without a per-allocation
 * explicit flush.  Resources the caller left in a non-copyable state (UAV,
 * render target) are skipped and keep needing an explicit flush.  Returns the
 * number of allocations flushed. */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_xmem_gpu_flush_dirty_all(void);

/* Dirty-page accounting: flushes that used the write watch, the 4 KiB pages
 * copied that way, and flushes that fell back to a whole-allocation copy. */
GDKHOST_API void GDKHOST_CALL gdkhost_xmem_gpu_dirty_stats(
    uint64_t* dirty_flushes, uint64_t* dirty_pages, uint64_t* whole_flushes);

/* Copy GPU writes back into the CPU mirror.  The caller must have completed
 * and fenced its GPU work and left the resource in COMMON. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_refresh(
    void* address, gdkhost_size size);

/* Tell the registry which D3D12_RESOURCE_STATES the resource is in.  Needed
 * before flush/refresh after the caller used the resource as a UAV. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_set_state(
    void* address, uint32_t d3d12_state);

/* GPU-visible budget, in user bytes.  0 means unlimited. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_set_budget(
    uint64_t bytes);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_gpu_get_budget(
    uint64_t* used, uint64_t* limit);

/* Title memory budget for the CPU arena, in user bytes; 0 means unlimited.
 * The console hands a title a fixed pool (13.5 GiB with Advanced title
 * memory), so an allocation that would exceed the budget fails with
 * GDKHOST_XMEM_ERR_BUDGET instead of silently over-committing the host.  The
 * title profile applies this automatically. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_set_title_budget(
    uint64_t bytes);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_get_title_budget(
    uint64_t* used, uint64_t* limit);

/* ================================================================== */
/* 9. Optional GDK-compatible names                                   */
/* ================================================================== */
#if defined(GDKHOST_ENABLE_GDK_NAMES) && GDKHOST_ENABLE_GDK_NAMES
void* GDKHOST_CALL XMemAlloc(gdkhost_size size, uint64_t attributes);
void  GDKHOST_CALL XMemFree(void* p, uint64_t attributes);
gdkhost_bool GDKHOST_CALL XMemVirtualQuery(
    gdkhost_handle process, const void* address,
    gdkhost_xmem_basic_information* buffer);
gdkhost_bool GDKHOST_CALL XMemGetWorkingSetStatistics(
    uint32_t working_set_flags,
    gdkhost_xmem_working_set_statistics* statistics);
void* GDKHOST_CALL XMemAllocDefault(gdkhost_size size, uint64_t attributes);
void  GDKHOST_CALL XMemFreeDefault(void* p, uint64_t attributes);
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XMEM_H */
