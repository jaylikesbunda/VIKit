/* gdkhost/xbox_standins.h -- Xbox-only import stand-ins for the guest-loader
 * testbed path (d3d12_xs / xmem / XAudio2_9 ordinals / AcpHal APU heap /
 * refusal stubs).
 *
 * Every entry point carries a provenance label, repeated in
 * maps/hosted.json and in gdkhost_standin_provenance():
 *
 *   SOURCED  -- signature from a public header or public document that is
 *               cited next to the declaration (Windows SDK 10.0.26100 headers
 *               installed locally, or a public docs.xbox.com page whose text
 *               is saved under <testbed>\psychonauts2\evidence\docs).
 *   OBSERVED -- argument shape recovered from the Psychonauts 2 testbed's
 *               own call sites (read-only disassembly, receipts under
 *               <testbed>\psychonauts2\evidence\callsites-*).  The caller
 *               RVA is cited.  Testbed evidence only; never target title evidence.
 *   ASSUMED  -- a choice the evidence does not fix (named here so it can be
 *               revisited).
 *
 * Nothing in this header is a fidelity claim about the console.  A stand-in
 * maps the call onto a PC facility, refuses it with a documented HRESULT, or
 * stays unbound (the loader then stops with a named trap).
 *
 * All entry points use the x64 Microsoft ABI and can be handed out verbatim
 * by a sandboxed loader for the matching module!symbol.
 *
 * Modified 2026-11-23 (RAGE-on-Scarlett ABI preparation; not target title evidence):
 * added XMemMapPhysicalPagesScatter, the AcpHal IAcpHal/SHAPE_CONTEXTS surface
 * (implemented in src/acphal.c, which is GPL-3.0-or-later -- see
 * docs/acphal-provenance.md) and dxcompiler_xs!DxcCreateInstance
 * (src/dxcompiler_xs.c).  The AcpHal and dxc refusal helpers below are now
 * diagnostic negative controls, not the bound entry points.
 */
#ifndef GDKHOST_XBOX_STANDINS_H
#define GDKHOST_XBOX_STANDINS_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ===================================================================== */
/* d3d12_xs.dll                                                          */
/* ===================================================================== */

/* IID_ID3D12Device {189819f1-1db6-4b57-be54-1821339b85f7}.
 * SOURCED: Windows SDK 10.0.26100 um/d3d12.h DEFINE_GUID(IID_ID3D12Device).
 * Bound as a DATA import (the IAT slot holds this object's address). */
GDKHOST_API extern const gdkhost_guid gdkhost_iid_ID3D12Device;

/* PC-known D3D12_ROOT_SIGNATURE_FLAGS bits (SDK 10.0.26100 d3d12.h enum,
 * 0x1 .. 0x800).  Any other bit is treated as a console-only bit. */
#define GDKHOST_D3D12_ROOT_SIGNATURE_PC_FLAGS 0x00000FFFu

/* D3D12CreateDevice(IUnknown* adapter, D3D_FEATURE_LEVEL, REFIID, void**).
 * SOURCED: d3d12.h PFN_D3D12_CREATE_DEVICE.  OBSERVED call 0x2F2ED84
 * (rcx=adapter, edx=feature level, r8=&IID_ID3D12Device, r9=&out).
 * Forwarded verbatim to System32 d3d12.dll. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_create_device(
    void* adapter, int32_t minimum_feature_level, const gdkhost_guid* riid,
    void** device);

/* D3D12SerializeRootSignature(const D3D12_ROOT_SIGNATURE_DESC*,
 *     D3D_ROOT_SIGNATURE_VERSION, ID3DBlob**, ID3DBlob**).
 * SOURCED: d3d12.h PFN_D3D12_SERIALIZE_ROOT_SIGNATURE.
 * Console-only flag bits (outside GDKHOST_D3D12_ROOT_SIGNATURE_PC_FLAGS):
 *   default                   -> bits masked on a private copy, logged once
 *                                per distinct pattern, then forwarded;
 *   GDKHOST_D3D12_PROBE=1     -> same masking, logged as probe mode (NOT a
 *                                fidelity claim);
 *   GDKHOST_D3D12_STRICT_ROOTSIG=1 -> E_INVALIDARG, logged, nothing forwarded.
 * The same policy applies to gdkhost_d3d12_serialize_versioned_root_signature. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_serialize_root_signature(
    const void* desc, int32_t version, void** blob, void** error_blob);

/* D3D12XboxCreateDevice(adapter, const params*, REFIID, void** device).
 * OBSERVED (Psychonauts 2 testbed only): call site 0x2F2EF86 (function
 *   0x2F2EE40) passes
 *   rcx = 0 (no adapter), rdx = &params on the stack, r8 = &IID_ID3D12Device
 *   (.rdata 0x47A14E8), r9 = &device; the result is HRESULT-checked (jns).
 *   params as written by the caller (>= 0x48 bytes):
 *     +0x00 u32 0x00020004   (version-like constant)
 *     +0x04 u32 debug flags  (same value passed to SetProcessDebugFlags)
 *     +0x08 u32 0xFFFFFFFF   +0x0C u32 0
 *     +0x10 u64 0            +0x18 u64 0xFFFFFFFFFFFFFFFF
 *     +0x20 u32 0            +0x24 u32 bool from a config lookup
 *     +0x28 u64 0            +0x30 16 bytes 0     +0x40 u64 0
 *   Only +0x00/+0x04 are logged; no field is interpreted (ASSUMED safe).
 * Behaviour: creates a PC device (default hardware adapter;
 * GDKHOST_D3D12_ADAPTER=warp selects WARP; GDKHOST_D3D12_DEBUG=1 requests
 * initialization of the debug layer before device creation), then performs
 * QueryInterface(riid) on a strict Xbox-ABI devicex-proxy. The proxy owns
 * the slot and child-object ABI translations and refusals; there is no
 * host-side vtable overlay. A non-NULL adapter is refused
 * (E_INVALIDARG): its console type is unknown. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_d3d12x_create_device(
    void* adapter, const void* params, const gdkhost_guid* riid, void** device);

/* D3D12XboxSetProcessDebugFlags(UINT flags) -> HRESULT.
 * OBSERVED 0x2F2EE96 (ecx = flags, eax checked with jns).  S_OK no-op,
 * logged. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_d3d12x_set_process_debug_flags(
    uint32_t flags);

/* Legacy cutoff of the removed overlay, not a description of proxy routing. */
#define GDKHOST_D3D12X_FORWARDED_SLOTS 44u

typedef struct gdkhost_d3d12x_stats {
    uint32_t struct_size;
    uint32_t version;               /* 1 */
    uint64_t devices_created;
    uint64_t devices_failed;
    uint64_t root_signatures_rejected;
    uint64_t root_signatures_masked;
    uint64_t slots_refused;         /* legacy, zero; use devicex proxy stats */
    uint32_t last_refused_slot;     /* legacy, 0xFFFFFFFF */
    uint32_t last_rejected_flags;   /* console-only bits last seen */
    uint32_t last_debug_flags;
    uint32_t last_params_version;
    int32_t  last_create_hr;
    uint32_t warp;                  /* 1 when the last device was WARP */
    uint32_t debug_layer;           /* 1 if debug requested and InfoQueue verified */
    uint32_t reserved;
} gdkhost_d3d12x_stats;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_d3d12x_get_stats(
    gdkhost_d3d12x_stats* stats);

/* Probe mode switch for tests (overrides the environment; -1 = environment). */
GDKHOST_API void GDKHOST_CALL gdkhost_d3d12_set_probe_mode(int32_t mode);

/* ===================================================================== */
/* xmem.dll (Xbox page / physical-page surface)                          */
/* ===================================================================== */

/* winnt.h (SDK 10.0.26100) values the console words reuse. SOURCED. */
#define GDKHOST_MEM_COMMIT        0x00001000u
#define GDKHOST_MEM_RESERVE       0x00002000u
#define GDKHOST_MEM_TOP_DOWN      0x00100000u
#define GDKHOST_MEM_PHYSICAL      0x00400000u
#define GDKHOST_MEM_LARGE_PAGES   0x20000000u
#define GDKHOST_MEM_4MB_PAGES     0x80000000u
#define GDKHOST_MEM_64K_PAGES     (GDKHOST_MEM_LARGE_PAGES | GDKHOST_MEM_PHYSICAL)
#define GDKHOST_PAGE_NOCACHE      0x00000200u
#define GDKHOST_PAGE_WRITECOMBINE 0x00000400u
#define GDKHOST_PAGE_GRAPHICS_MASK 0x0007F800u /* PAGE_GRAPHICS_* 0x800..0x40000 */

#define GDKHOST_XMEM_PHYSICAL_PAGE_SIZE 0x10000u   /* 64 KiB, public doc */

/* XMemAllocDefault / XMemFreeDefault.  SOURCED: docs.xbox.com
 * XMEMALLOC_ROUTINE (PVOID(SIZE_T, ULONGLONG)) and XMemFreeDefault
 * (VOID(PVOID, ULONGLONG)).  Routed to the existing gdkhost_xmem arena. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_alloc_default(gdkhost_size size,
                                                         uint64_t attributes);
GDKHOST_API void GDKHOST_CALL gdkhost_xmem_free_default(void* p,
                                                        uint64_t attributes);

/* XMemVirtualAlloc(PVOID address, SIZE_T size, DWORD allocation_type,
 *                  ULONG64 xmem_flags, DWORD protect) -> PVOID.
 * SOURCED: argument order from the public example on docs.xbox.com
 *   XMemMapPhysicalPages ("XMemVirtualAlloc(NULL, 4MB, MEM_64K_PAGES |
 *   MEM_RESERVE, XMEM_CPU | XMEM_MAPPABLE, PAGE_READWRITE)") and the public
 *   "Game OS memory manager" page ("closely matched to VirtualAlloc with the
 *   addition of a new XMemFlags field").
 * OBSERVED: 14 call sites, e.g. 0x2F1FCCF (0, size, 0x20402000, 3, 0x2402),
 *   0x2F30661 (0, n<<16, 0x20402000, 0x23, 0x2404), 0xF77280 (addr, size,
 *   0x20401000, -, 0x22004).  The fifth argument is a 32-bit stack word.
 * Translation:
 *   MEM_PHYSICAL|MEM_RESERVE without MEM_COMMIT -> a placeholder reservation
 *     (VirtualAlloc2 MEM_RESERVE_PLACEHOLDER, 64 KiB granular) that
 *     gdkhost_xmem_map_physical_pages can alias into;
 *   MEM_COMMIT inside such a reservation -> that 64 KiB slot becomes private
 *     committed memory (MEM_REPLACE_PLACEHOLDER);
 *   anything else -> VirtualAlloc/VirtualAlloc2 with the PC bits only
 *     (2 MiB alignment for MEM_LARGE_PAGES, 4 MiB for MEM_4MB_PAGES reserves).
 *   PAGE_GRAPHICS_*, PAGE_WRITECOMBINE and PAGE_NOCACHE are recorded and
 *   stripped (a CPU-only host mapping); a protect word without CPU access
 *   bits becomes PAGE_READWRITE (ASSUMED).  Unknown bits are logged.
 *   xmem_flags are recorded verbatim and never interpreted (ASSUMED). */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_virtual_alloc(
    void* address, gdkhost_size size, uint32_t allocation_type,
    uint64_t xmem_flags, uint32_t protect);

/* XMemAllocatePhysicalPages(ULONG64 flags, PULONG_PTR count,
 *                           PULONG_PTR page_array) -> BOOL.
 * SOURCED: public example "XMemAllocatePhysicalPages(XMEM_2MB_CLUSTERS,
 *   &PageCount, PageArray)" on docs.xbox.com XMemMapPhysicalPages.
 * OBSERVED 0x2F29885/0x2F30699: ecx = 0x20400000 (MEM_64K_PAGES), rdx =
 *   &count, r8 = 8-byte page array; eax tested, retried once.
 * Each page frame is 64 KiB of a pagefile-backed section; frames are zeroed
 * on allocation.  All-or-nothing: on failure *count = 0, FALSE,
 * ERROR_NOT_ENOUGH_MEMORY.  Limit: GDKHOST_XMEM_PHYS_LIMIT_MB (default
 * 8192). */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_allocate_physical_pages(
    uint64_t flags, uintptr_t* count, uintptr_t* page_array);

/* XMemFreePhysicalPages(ULONG_PTR count, PULONG_PTR page_array) -> BOOL.
 * SOURCED: docs.xbox.com XMemFreePhysicalPages.  OBSERVED 0x2F2749F.
 * Every frame is validated first (unknown, free or duplicated frame ->
 * FALSE, ERROR_INVALID_PARAMETER, nothing freed).  Mapped views of a freed
 * frame are unmapped back to placeholders. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_free_physical_pages(
    uintptr_t count, const uintptr_t* page_array);

/* XMemMapPhysicalPages(PVOID va, ULONG_PTR count, PULONG_PTR page_array)
 * -> PVOID.  SOURCED: docs.xbox.com XMemMapPhysicalPages (NULL page_array
 * unmaps; the same frame may be mapped many times; differing cache
 * attributes are an error).  OBSERVED 0x2F298D7/0x2F306E5.
 * va must be 64 KiB aligned and inside one placeholder reservation made by
 * gdkhost_xmem_virtual_alloc. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_map_physical_pages(
    void* virtual_address, uintptr_t count, const uintptr_t* page_array);

/* XMemMapPhysicalPagesScatter(PVOID* VirtualAddressArray, ULONG_PTR
 * NumberOfPages, PULONG_PTR PageArray) -> BOOL.
 * SOURCED: docs.xbox.com XMemMapPhysicalPagesScatter.  The documented shape is
 * a BOOL, not the PVOID of XMemMapPhysicalPages:
 *   - VirtualAddressArray is an array of NumberOfPages virtual addresses; it
 *     cannot be NULL, every entry must be a 64 KiB-aligned address inside a
 *     mappable reservation (XMemVirtualAlloc MEM_64K_PAGES | MEM_RESERVE);
 *   - PageArray is a parallel array of PFNs.  A NULL PageArray unmaps every
 *     address in the array; a NULL entry (0) unmaps just that address; a PFN
 *     entry maps that address to the frame (replacing any earlier view);
 *   - the addresses need not be contiguous or in one reservation, which is the
 *     whole point of the Scatter form.
 * Returns TRUE on success, FALSE on a mapping failure.  Nothing is mapped when
 * a request is rejected up front (bad pointer, unaligned address, address
 * outside a reservation, unknown/free PFN, cache mismatch, an address listed
 * twice); a failure that the OS reports midway leaves the entries applied
 * before it, exactly as the single-range form does.  SetLastError carries the
 * host diagnostic (ERROR_INVALID_PARAMETER / ERROR_INVALID_ADDRESS /
 * ERROR_NOT_SUPPORTED); the documented contract is only the BOOL result.
 * Entries listed twice in one call are refused (ASSUMED: the documentation
 * does not say what a duplicate does). */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_map_physical_pages_scatter(
    void* const* virtual_address_array, uintptr_t count,
    const uintptr_t* page_array);

/* Write `size` bytes directly into an array of allocated 64 KiB physical
 * page frames starting at `page_offset & 0xFFFF` in the first frame.
 * Used by Xbox X2 DirectStorage requests with PAGE_DESTINATION (bit 21). */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_write_physical(
    const uintptr_t* page_array, uint64_t page_offset,
    const void* data, size_t size);

/* Alias physical pages currently mapped at `[from_va, from_va + len)` onto
 * `[to_va, to_va + len)` (or unmap `[to_va, to_va + len)` when `from_va == 0`).
 * When `repeat_first` is non-zero, every 64 KiB page of `[to_va, to_va + len)`
 * is aliased to the single page at `from_va`.  Used by CopyPageMappingsBatchX. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_map_alias(
    uint64_t to_va, uint64_t from_va, uint64_t len, int repeat_first);

/* Monotonic counter bumped whenever any physical page view is unmapped/freed. */
GDKHOST_API uint64_t GDKHOST_CALL gdkhost_xmem_unmap_generation(void);

/* XMemTransferMemory -- OBSERVED only: one call, a tail jump at 0x24399C
 * with ecx = 0 and rdx = 0x4000000 (64 MiB) right after runtime
 * initialisation; the caller (0x244BA5) ignores the result.  There is no
 * source or destination pointer, so this is a budget transfer, not a copy.
 * The stand-in records (kind, bytes) and returns 0 (ASSUMED return type).
 * It is a diagnostic host extension: the import binding is REFUSED
 * (gdkhost_refuse_xmem_transfer_memory), because the widths and return type
 * cannot be proven. */
GDKHOST_API int32_t GDKHOST_CALL gdkhost_xmem_transfer_memory(
    uint32_t kind, uint64_t bytes);

typedef struct gdkhost_xmem_xbox_attributes {
    uint32_t struct_size;
    uint32_t version;              /* 1 */
    void*    base;
    uint64_t size;
    uint32_t allocation_type;      /* raw word as passed */
    uint32_t protect;              /* raw word as passed */
    uint64_t xmem_flags;           /* raw word as passed */
    uint32_t host_protect;         /* what the host mapping uses */
    uint32_t unknown_type_bits;
    uint32_t unknown_protect_bits;
    uint32_t placeholder;          /* 1 for a mappable reservation */
} gdkhost_xmem_xbox_attributes;

/* Look up the recorded attributes of the reservation containing address. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xmem_xbox_query(
    const void* address, gdkhost_xmem_xbox_attributes* out);

typedef struct gdkhost_xmem_xbox_stats {
    uint32_t struct_size;
    uint32_t version;              /* 1 */
    uint64_t virtual_allocs;
    uint64_t virtual_alloc_failures;
    uint64_t placeholders;
    uint64_t frames_allocated;     /* currently allocated */
    uint64_t frames_total;         /* frames backed by sections */
    uint64_t frame_allocs;
    uint64_t frame_frees;
    uint64_t maps;
    uint64_t unmaps;
    uint64_t map_failures;
    uint64_t free_failures;
    uint64_t transfers;
    uint64_t transfer_bytes;
    uint32_t last_transfer_kind;
    uint32_t unknown_bits_seen;
} gdkhost_xmem_xbox_stats;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xmem_xbox_get_stats(
    gdkhost_xmem_xbox_stats* stats);

/* Test helper: the host address of a frame's backing page (a private
 * read/write view), or NULL for an unknown/free frame. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xmem_frame_pointer(uintptr_t frame);

/* ===================================================================== */
/* XAudio2_9.dll ordinals                                                */
/* ===================================================================== */
/* Each resolver returns the System32 xaudio2_9.dll export for the ordinal
 * only when the ordinal resolves to the same address as the named export
 * (local table: 2 CreateAudioReverb, 4 CreateFX, 5 X3DAudioCalculate,
 * 6 X3DAudioInitialize), else NULL (the loader then traps).
 * SOURCED signatures: xaudio2fx.h CreateAudioReverb(IUnknown**), xapofx.h
 * CreateFX(REFCLSID, IUnknown**, const void*, UINT32), x3daudio.h
 * X3DAudioInitialize(UINT32, FLOAT, X3DAUDIO_HANDLE) and
 * X3DAudioCalculate(handle, listener*, emitter*, UINT32, DSP_SETTINGS*).
 * OBSERVED: #2 at 0xF6971B (rcx = &out), #4 at 0xF6A7FB (rcx = FXEQ CLSID
 * {F5E01117-...}, rdx = &out, r8 = r9 = 0), #5 at 0xF6C5A3/0xF6CC4A/
 * 0xF6CD96 (5 args, flags 0x11), #6 at 0xF68B11 (ecx = 0x3F, xmm1 = speed of
 * sound, r8 = handle).  XMA source formats are not translated here: the PC
 * engine rejects them at CreateSourceVoice (tests prove it); decoding is
 * tools/audio-voice's job. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal2(void);
GDKHOST_API void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal4(void);
GDKHOST_API void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal5(void);
GDKHOST_API void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal6(void);
/* Name the local ordinal resolves to ("" when it does not match). */
GDKHOST_API const char* GDKHOST_CALL gdkhost_xaudio2_ordinal_name(unsigned ordinal);

/* ===================================================================== */
/* AcpHal.dll APU heap (CPU heap)                                         */
/* ===================================================================== */
/* SOURCED: docs.xbox.com ApuCreateHeap / ApuAlloc / ApuFree / ApuHeapGetState /
 * ApuMapApuAddress / ApuMapVirtualAddress.  OBSERVED: APU_ADDRESS is 32-bit
 * (results stored as dwords at 0x361480C, 0x3616CE7; ApuMapApuAddress takes
 * ecx loaded from a dword at 0x3616CCD); ApuAlloc flags values 1 and 2 at
 * 0x23425CA/0x2342678.  ASSUMED: 1 = cached pool, 2 = non-cached pool;
 * APU_E_HEAP_ALREADY_ALLOCATED value (HRESULT_FROM_WIN32(ERROR_ALREADY_EXISTS)).
 * The heap is ordinary CPU memory; an APU address is offset + 0x10000. */
#define GDKHOST_APU_ALLOC_CACHED     1u
#define GDKHOST_APU_ALLOC_NONCACHED  2u
#define GDKHOST_APU_E_HEAP_ALREADY_ALLOCATED ((gdkhost_hresult)0x800700B7)

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_apu_create_heap(
    uint32_t cached_bytes, uint32_t noncached_bytes);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_apu_alloc(
    void** virtual_address, uint32_t* apu_address, uint32_t size,
    uint32_t alignment, uint32_t flags);
GDKHOST_API void GDKHOST_CALL gdkhost_apu_free(void* virtual_address);
/* ApuHeapState.  SOURCED: docs.xbox.com ApuHeapState -- five UINT32 fields in
 * this order (bytesFree, bytesAllocated, bytesLost,
 * maximumBlockSizeAvailable, allocationCount), 0x14 bytes on every platform.
 * The public prototype is
 *   HRESULT ApuHeapGetState(ApuHeapState* apuHeapState,
 *                           UINT32 flags = APU_ALLOC_CACHED)
 * so the x64 call is RCX = the caller's 0x14-byte buffer, EDX = the heap
 * selector (1 cached, 2 non-cached), HRESULT in EAX.  The buffer is passed by
 * pointer and written in full (5 dwords, never more), so no NDA tail exists.
 * `flags` is a real argument (not a hidden one) and is honoured: the state is
 * the selected pool's, never a mixture.  The documented errors are
 * APU_E_HEAP_NOT_ALLOCATED and E_INVALIDARG; this host auto-creates the
 * default heap (as ApuAlloc already does) instead of failing a query, because
 * the heap persists for the life of the process. */
typedef struct gdkhost_apu_heap_state {
    uint32_t bytes_free;                   /* unallocated bytes in the pool */
    uint32_t bytes_allocated;              /* sum of the live block sizes */
    uint32_t bytes_lost;                   /* 0: every unallocated byte is free */
    uint32_t maximum_block_size_available; /* largest contiguous free span */
    uint32_t allocation_count;             /* live blocks in the pool */
} gdkhost_apu_heap_state;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_apu_heap_get_state(
    gdkhost_apu_heap_state* state, uint32_t flags);
GDKHOST_API void* GDKHOST_CALL gdkhost_apu_map_apu_address(uint32_t apu_address);
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_apu_map_virtual_address(
    const void* virtual_address);
/* Test helper: blocks currently allocated. */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_apu_live_blocks(void);

/* ===================================================================== */
/* AcpHal.dll ACP client (IAcpHal) and SHAPE context arrays              */
/* ===================================================================== */
/* SOURCED: docs.xbox.com AcpHalCreate (HRESULT AcpHalCreate(IAcpHal**)),
 * AcpHalAllocateShapeContexts (HRESULT(SHAPE_CONTEXTS*)), and
 * AcpHalReleaseShapeContexts (HRESULT(void)).  The documented failures are
 * E_OUTOFMEMORY for create; E_INVALIDARG / E_OUTOFMEMORY /
 * ACP_E_ALREADY_ALLOCATED for allocate; ACP_E_NOT_ALLOCATED for release.
 *
 * ACP_E_ALREADY_ALLOCATED is 0x8AC80001: externally reported
 * (audiokinetic.com/qa/4067, "HRESULT value to 0x8ac80001 which correspond to
 * ACP_E_ALREADY_ALLOCATED") and the same facility as the xapu.dll
 * "no results" code 0x8AC81001.  The other ACP codes below are ASSUMED: the
 * public pages name them but publish no value, so the facility is kept and the
 * code is allocated in the order this host uses them.
 *
 * There is no ACP, SHAPE or XMA hardware on a PC.  AcpHalCreate hands out a
 * host client object whose IAcpHal methods acknowledge commands and tick
 * audio-frame messages (so a title's mixer loop runs) and decode nothing;
 * AcpHalAllocateShapeContexts reserves zeroed CPU memory through the APU heap
 * above and fills the APU addresses, but no context is ever read by hardware.
 * This is platform/RAGE ABI preparation, not audio fidelity. */
#define GDKHOST_ACP_E_ALREADY_ALLOCATED ((gdkhost_hresult)0x8AC80001) /* confirmed */
#define GDKHOST_ACP_E_ALREADY_CONNECTED ((gdkhost_hresult)0x8AC80002) /* ASSUMED code */
#define GDKHOST_ACP_E_NOT_CONNECTED     ((gdkhost_hresult)0x8AC80003) /* ASSUMED code */
#define GDKHOST_ACP_E_NOT_ALLOCATED     ((gdkhost_hresult)0x8AC80004) /* ASSUMED code */
#define GDKHOST_ACP_E_QUEUE_FULL        ((gdkhost_hresult)0x8AC80005) /* ASSUMED code; not
                                                                       * returned by this host
                                                                       * (the message ring drops
                                                                       * the oldest instead) */

/* ACP_MESSAGE_TYPE bits (SOURCED: docs.xbox.com ACP_MESSAGE_TYPE). */
#define GDKHOST_ACP_MESSAGE_AUDIO_FRAME_START    0x01u
#define GDKHOST_ACP_MESSAGE_COMMAND_COMPLETED    0x10u
#define GDKHOST_ACP_MESSAGE_DISCONNECTED         0x80u

/* SHAPE_CONTEXTS.  SOURCED: docs.xbox.com SHAPE_CONTEXTS field list
 * (six counts, six arrays, six APU_ADDRESS values).  APU_ADDRESS is the
 * 32-bit address of the APU heap above (OBSERVED width).  The host type keeps
 * the documented order, so sizeof is 0x60 on x64. */
typedef struct gdkhost_shape_contexts {
    uint32_t num_src_contexts;
    uint32_t num_eqcomp_contexts;
    uint32_t num_filtvol_contexts;
    uint32_t num_dma_contexts;
    uint32_t num_xma_contexts;
    uint32_t num_pcm_contexts;
    void*    src_context_array;
    void*    eqcomp_context_array;
    void*    filtvol_context_array;
    void*    dma_context_array;
    void*    xma_context_array;
    void*    pcm_context_array;
    uint32_t apu_src_context_array;
    uint32_t apu_eqcomp_context_array;
    uint32_t apu_filtvol_context_array;
    uint32_t apu_dma_context_array;
    uint32_t apu_xma_context_array;
    uint32_t apu_pcm_context_array;
} gdkhost_shape_contexts;

/* ACP_MESSAGE, host layout.  The public ACP_MESSAGE is
 * { UINT32 type; UINT32 droppedMessageCount; UINT32 usec; union {...} }, with
 * ACP_MESSAGE_COMMAND_COMPLETED { UINT32 commandType; UINT64 commandId;
 * UINT32 audioFrame; } (SOURCED: docs.xbox.com).  The layout below is the one
 * the xvalkyrie testbed's ACP client fills and the one a title's mixer reads:
 * 32 bytes, with the "value" qword carrying the command type and id packed
 * together on the early-kit 24-byte message form.  Adapted, see acphal.c. */
typedef struct gdkhost_acp_message {
    uint32_t type;
    uint32_t dropped_message_count;
    uint64_t value;
    uint64_t id;
    uint32_t audio_frame;
    uint32_t unused;
} gdkhost_acp_message;

/* IAcpHal is a plain C++ class, not an IUnknown: slot 0 is Connect, there is
 * no QueryInterface/AddRef, and the destructor is the last slot.  SOURCED
 * method list (docs.xbox.com IAcpHal): Connect, Disconnect, GetNumMessages,
 * PopMessage, SubmitCommand.  The slot ORDER below and the trailing release
 * slot are OBSERVED from the xvalkyrie testbed's ACP client, which boots
 * titles through this vtable; the public page lists the methods but does not
 * order them.  Treat the order as ASSUMED-but-observed: revisit it if a call
 * site disagrees. */
typedef struct gdkhost_ia_cphal gdkhost_ia_cphal;

typedef struct gdkhost_ia_cphal_vtable {
    gdkhost_hresult (GDKHOST_CALL* connect)(gdkhost_ia_cphal* self,
                                            uint32_t num_commands,
                                            uint32_t num_messages);
    gdkhost_hresult (GDKHOST_CALL* disconnect)(gdkhost_ia_cphal* self);
    gdkhost_hresult (GDKHOST_CALL* submit_command)(gdkhost_ia_cphal* self,
                                                   uint32_t command,
                                                   uint64_t command_id,
                                                   uint32_t audio_frame,
                                                   const void* data,
                                                   uint32_t notification);
    gdkhost_bool (GDKHOST_CALL* pop_message)(gdkhost_ia_cphal* self,
                                             gdkhost_acp_message* message);
    uint32_t (GDKHOST_CALL* get_num_messages)(gdkhost_ia_cphal* self);
    void (GDKHOST_CALL* release)(gdkhost_ia_cphal* self);
} gdkhost_ia_cphal_vtable;

/* AcpHalCreate is a one-argument call and the client it returns is a 0x48-byte
 * allocation (the boot finding that motivated this stand-in): a vtable pointer
 * plus 0x40 bytes of host state.  Only the vtable pointer is ABI; the state
 * words are host-private and a title must not read them. */
struct gdkhost_ia_cphal {
    const gdkhost_ia_cphal_vtable* vtable;
    uint64_t host_state[8];
};

/* AcpHalCreate(IAcpHal** acp) -> HRESULT.  S_OK with a live client, E_INVALIDARG
 * for a NULL out pointer, E_OUTOFMEMORY when the 0x48-byte allocation fails. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_acphal_create(
    gdkhost_ia_cphal** acp);

/* AcpHalAllocateShapeContexts(SHAPE_CONTEXTS*) -> HRESULT.
 * E_INVALIDARG for NULL or for numSrcContexts != numPcmContexts +
 * numXmaContexts (the documented requirement), ACP_E_ALREADY_ALLOCATED while
 * arrays are live, E_OUTOFMEMORY when the APU heap cannot satisfy a request.
 * Each context entry is 64 bytes (ASSUMED: the largest entry the testbed saw),
 * 256-byte aligned, zeroed, in the cached APU pool. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_acphal_allocate_shape_contexts(
    gdkhost_shape_contexts* context_arrays);

/* AcpHalReleaseShapeContexts(void) -> HRESULT.  S_OK after releasing, or
 * ACP_E_NOT_ALLOCATED when nothing is live. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_acphal_release_shape_contexts(
    void);

/* Test helper: 1 while shape context arrays are live. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_acphal_shape_contexts_live(void);

/* ===================================================================== */
/* xapu.dll -- the console audio decoder queue                           */
/* ===================================================================== */
/* xapu.dll is the Series console's audio decoder: a queue of commands and
 * results, with Opus decoding and sample-rate conversion on the audio
 * hardware.  There is no such hardware on a PC, so the host answers every
 * command at once and returns silence of the requested length.  This is ABI
 * preparation for the title's mixer loop, not audio fidelity.
 *
 * PROVENANCE (OBSERVED; not target title evidence)
 *   OBSERVED  XApuConnect  call 0x36D4ECB: RCX = a six-dword input block on
 *             the stack (+0x00 process, +0x04 streams = 0x140, +0x08
 *             commands-per-stream = 0xE, +0x0C data bytes, +0x10
 *             frames-per-output, +0x14 options = 4), RDX = the output block,
 *             R8 = the handle slot; the result is HRESULT-checked (jns).
 *   OBSERVED  XApuEnqueueCommand calls 0x36D495D/0x36D4A91/0x36D4B86:
 *             RCX = client, RDX = a 0x18-byte command (type +0x00, stream
 *             +0x04, sequence +0x08, options +0x0C, context +0x10), R8 =
 *             the count slot.  The callers compare the result's +0x00 type
 *             and read the +0x10 context back.
 *   OBSERVED  XApuDequeueResult calls 0x36D50E3/0x36D522C/0x36D546F: RCX =
 *             client, RDX = a zeroed 0x50-byte result block; the caller
 *             reads +0x00 (type) and, when the type is 2, +0x10 (context).
 *             The no-results HRESULT 0x8AC81001 is tested directly.
 *   OBSERVED  XApuDisconnect / XApuGetResultCount shapes and the 0x8AC81001
 *             no-results code come from the same call sites and from the
 *             GPL-3.0 xvalkyrie xapu client (src/acphal.c is adapted from
 *             that file; see docs/acphal-provenance.md).
 *   ASSUMED   The process-command field names beyond the observed offsets
 *             (ramp/pitch/first-frame) are named after xvalkyrie; the host
 *             only reads the observed offsets and validates every pointer
 *             before writing silence.
 *
 * Layout: every block is #pragma pack(1), so the observed offsets above are
 * fixed without padding surprises (the same layout xvalkyrie uses).
 *   XApuCommand          0x18
 *   XApuActivate         0x1C
 *   XApuProcess          0x40
 *   XApuResult           0x50
 *   XApuConnectInput     0x18
 *   XApuConnectOutput    0x10
 */
#pragma pack(push, 1)
typedef struct gdkhost_xapu_command {
    uint32_t type;      /* +0x00 */
    uint32_t stream;    /* +0x04 */
    uint32_t sequence;  /* +0x08 */
    uint32_t options;   /* +0x0C */
    void*    context;   /* +0x10 */
} gdkhost_xapu_command;

typedef struct gdkhost_xapu_activate {
    gdkhost_xapu_command id;
    uint32_t channels;  /* +0x18 */
} gdkhost_xapu_activate;

typedef struct gdkhost_xapu_process {
    gdkhost_xapu_command id;          /* +0x00 */
    float    ramp;                    /* +0x18 */
    float    pitch;                   /* +0x1C */
    uint32_t first_frame;             /* +0x20 */
    uint32_t frames;                  /* +0x24 */
    uint32_t input_bytes;             /* +0x28 */
    void*    input;                   /* +0x2C */
    uint32_t output_bytes;            /* +0x34 */
    void*    output;                  /* +0x38 */
} gdkhost_xapu_process;

typedef struct gdkhost_xapu_result {
    gdkhost_xapu_command id;          /* +0x00 */
    uint32_t state;                   /* +0x18 */
    uint64_t state_data;              /* +0x1C */
    uint64_t time;                    /* +0x24 */
    gdkhost_hresult error;            /* +0x2C */
    uint32_t frames;                  /* +0x30 */
    uint32_t output_bytes;            /* +0x34 */
    void*    output;                  /* +0x38 */
    float    pitch;                   /* +0x40 */
    uint32_t input_bytes;             /* +0x44 */
    void*    input;                   /* +0x48 */
} gdkhost_xapu_result;

typedef struct gdkhost_xapu_connect_input {
    uint32_t process;              /* +0x00 */
    uint32_t streams;              /* +0x04 */
    uint32_t commands_per_stream;  /* +0x08 */
    uint32_t data_bytes;           /* +0x0C */
    uint32_t frames_per_output;    /* +0x10 */
    uint32_t options;              /* +0x14 */
} gdkhost_xapu_connect_input;

typedef struct gdkhost_xapu_connect_output {
    void* data;   /* +0x00 */
    void* ready;  /* +0x08 (a HANDLE, kept as void* so the header needs no windows.h) */
} gdkhost_xapu_connect_output;
#pragma pack(pop)

/* Result-state bits used by this host (the observed callers only test the
 * command type and the context pointer). */
#define GDKHOST_XAPU_STATE_OUTPUT_READY 0x1u
#define GDKHOST_XAPU_STATE_MORE_INPUT   0x2u
/* The documented "queue empty" HRESULT the observed callers compare with
 * directly (0x8AC81001). */
#define GDKHOST_XAPU_NO_RESULTS ((gdkhost_hresult)0x8AC81001)

/* XApuConnect(input, output, XApu**) -> HRESULT.
 * Allocates a process-lifetime client, the output data block (when
 * data_bytes != 0) and the ready event (when options bit 3 is set), and fills
 * both caller blocks.  A NULL/unwritable block is E_INVALIDARG; allocation
 * failure is E_OUTOFMEMORY. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xapu_connect(
    const gdkhost_xapu_connect_input* input,
    gdkhost_xapu_connect_output* output, void** handle);

/* XApuDisconnect(XApu*) -> HRESULT.  Releases the client and everything it
 * owns; E_INVALIDARG for NULL, S_OK otherwise. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xapu_disconnect(void* handle);

/* XApuEnqueueCommand(XApu*, const XApuCommand*, uint32_t* count) -> HRESULT.
 * Copies the command into a result and queues it; `count` is optional.  The
 * command is read only for the bytes the observed call sites write; every
 * pointer in a process command is validated before any output write. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xapu_enqueue_command(
    void* handle, const gdkhost_xapu_command* command, uint32_t* count);

/* XApuDequeueResult(XApu*, XApuResult*) -> HRESULT.  Copies exactly 0x50
 * bytes; GDKHOST_XAPU_NO_RESULTS when the queue is empty.  A NULL/unwritable
 * result block is E_INVALIDARG and nothing is written. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xapu_dequeue_result(
    void* handle, gdkhost_xapu_result* result);

/* XApuGetResultCount(XApu*, uint32_t* total) -> uint32_t (the same count).
 * The count is returned in EAX as well as through the optional out pointer. */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_xapu_get_result_count(
    void* handle, uint32_t* total);

/* XApuGetUtilization(uint32_t process, uint32_t streams, uint32_t* out) ->
 * HRESULT.  Fills the two documented dwords (available streams / maximum
 * streams) with the host's fixed decoder budget. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xapu_get_utilization(
    uint32_t process, uint32_t streams, uint32_t* utilization);

/* Test helper: clients currently connected (0 after a balanced disconnect). */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_xapu_live_clients(void);

/* ===================================================================== */
/* dxcompiler_xs.dll                                                     */
/* ===================================================================== */
/* DxcCreateInstance(REFCLSID, REFIID, LPVOID*) -> HRESULT.
 * SOURCED: dxcapi.h.  The host forwards to a real Windows dxcompiler.dll
 * (System32 first, then %GDKHOST_DXC_PATH%, then the newest Windows Kits 10
 * bin\*\x64\dxcompiler.dll) and returns the object DXC created.
 *
 * Lifetime: the module and its dxil.dll stay loaded for the process lifetime
 * and the interface pointer is returned unwrapped, so Release() runs DXC's own
 * destructor and frees with DXC's own allocator.  That is what avoids the
 * 0xC0000374 (heap corruption) a proxied or cross-heap Release produced.
 * A missing module is GDKHOST_E_HOST_MISSING, never E_NOTIMPL and never a
 * silent NULL: an unchecked caller must still see a failed HRESULT. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_dxc_create_instance(
    const gdkhost_guid* clsid, const gdkhost_guid* riid, void** out);

/* Test/diagnostic helper: 1 when a dxcompiler.dll could be located and loaded
 * (loads it, keeping it for the process lifetime), 0 otherwise. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_dxc_available(void);

/* Full path of the dxcompiler.dll in use ("" when none was loaded). */
GDKHOST_API const char* GDKHOST_CALL gdkhost_dxc_module_path(void);


/* ===================================================================== */
/* refusal stubs                                                         */
/* ===================================================================== */
/* Each returns a documented HRESULT, writes NULL through an out pointer
 * only where the signature names one, and logs module!symbol.  Bound only
 * where the policy in maps/hosted.json allows it (HRESULT-checked call
 * sites); every other blocked import stays a named trap.
 *
 * XCRDAPI.dll!DStorageGetFactory is NO LONGER a refusal: the observed call
 * sites do not test the HRESULT and then dereference the factory, so the
 * host binds the real gdkhost_dstorage_get_factory() from xcrdapi.h.  The
 * refusal below is kept only as a diagnostic/negative-control helper.
 *
 * The same applies to AcpHalCreate, AcpHalAllocateShapeContexts and
 * dxcompiler_xs!DxcCreateInstance: gdkhost_acphal_create() /
 * gdkhost_acphal_allocate_shape_contexts() / gdkhost_dxc_create_instance()
 * are the real entry points now (acphal.c, dxcompiler_xs.c), and
 * maps/hosted.json marks them status HOSTED / abi "exact".  Their refusal
 * helpers stay exported as diagnostic negative controls for tests only, and
 * are no longer what a title should bind. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_dstorage_get_factory(
    const gdkhost_guid* riid, void** out);                 /* E_NOINTERFACE */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xg_create_texture_computer(
    const void* desc, void** out);                         /* E_NOTIMPL */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_dxc_create_instance(
    const gdkhost_guid* clsid, const gdkhost_guid* riid, void** out); /* E_NOTIMPL */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_acphal_create(
    void** out);                                           /* E_NOTIMPL */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_acphal_allocate_shape_contexts(
    void* a, void* b);                                     /* E_NOTIMPL */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xapu_connect(
    void* a, void* b, void* c);                            /* E_NOTIMPL (negative control only) */
/* GameChat2 (every HRESULT-checked import shares this shape: no out write).
 * GameChatFailFastWithInform is NOT here: it is noreturn and is listed in
 * maps/hosted.json boundaries.symbols as a policy boundary. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_gamechat2(void);

/* XGameRuntime.dll!XGameEvent* / XGameTelemetry* wildcard families.
 *
 * Only XGameEventWrite has a public signature (its own exact entry).  The
 * other members of both families are undocumented, so the host cannot know
 * how many arguments they take or what they point at.  The old wildcard
 * binding treated the first two registers as (const char* name,
 * const char* json) and dereferenced them: that is a guessed ABI and a fault
 * waiting for a caller whose first argument is not a string.
 *
 * These stubs take NO parameters and touch NO argument register, so they are
 * safe for any arity.  They are bound as status REFUSED (never "exact"), and
 * they return a documented HRESULT: E_NOTIMPL, "this family is not hosted".
 * They never write through an out pointer, because the family may not have
 * one. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xgame_event_family(void);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_refuse_xgame_telemetry_family(
    void);

/* The last three entries that stayed status HOSTED / abi "source" because no
 * exact public signature exists:
 *
 *   xmem.dll!XMemTransferMemory
 *   XGameRuntime.dll!XErrorReport
 *   XGameRuntime.dll!XPackageUnmount
 *
 * The host implementations (gdkhost_xmem_transfer_memory,
 * gdkhost_xerror_report, gdkhost_xpackage_unmount) remain exported as
 * diagnostics and are still used by the runtime-provider seam and the tests,
 * but they are no longer the import binding: a wrong-width call into them
 * cannot be proven safe, and the guest-loader ABI gate stops a retail PE at
 * the import.  These no-argument stubs touch no argument register, so they
 * are safe for any arity, and return E_NOTIMPL ("not hosted") so boot
 * continues.  maps/hosted.json marks the three status REFUSED. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_refuse_xmem_transfer_memory(void);                  /* E_NOTIMPL */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_refuse_xerror_report(void);                         /* E_NOTIMPL */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_refuse_xpackage_unmount(void);                      /* E_NOTIMPL */

GDKHOST_API uint64_t GDKHOST_CALL gdkhost_refusal_count(void);

/* ABI-gate negative control (synthetic; not a console surface).
 *
 * gdk-selftest.dll!AbiGateProbe is not a real import: no observed PE names it.
 * tools/guest-loader/fixtures/src/fx_abi_gate.c imports it so the loader's ABI
 * gate still has a map record with abi="source" to refuse, now that every real
 * hosted entry is either abi="exact" or REFUSED.  The entry point takes no
 * arguments and returns S_OK, so a fixture run with --allow-source-abi binds
 * it and returns 0; a run without the flag must stop at the gate. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_selftest_abi_gate_probe(void);

/* ===================================================================== */
/* provenance table                                                      */
/* ===================================================================== */
typedef struct gdkhost_standin_info {
    const char* module;
    const char* symbol;
    const char* api;
    const char* provenance;        /* "SOURCED" / "OBSERVED" / "ASSUMED" (+ mix) */
    const char* evidence;
} gdkhost_standin_info;

/* index 0.. ; returns NULL past the end. */
GDKHOST_API const gdkhost_standin_info* GDKHOST_CALL gdkhost_standin_provenance(
    uint32_t index);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XBOX_STANDINS_H */
