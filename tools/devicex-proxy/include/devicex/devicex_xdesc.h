/* devicex_xdesc.h -- console (Xbox Series) descriptor heaps for devicex-proxy.
 *
 * Adapted for devicex-proxy from <testbed>/psychonauts2/graphics-prep/xdesc
 * (xdesc.h / xdesc.cpp).  That module is derived from xvalkyrie
 * src/runtime/modules/d3d12x/device.cpp and is distributed under the GNU
 * General Public License v3.0; see LICENSES/GPL-3.0.txt in this tree.
 *
 * This file is a MODIFIED copy (devicex_ prefix, SRWLOCK, explicit GPU base,
 * public GFX10 T#/S# decode).  The modifications are marked "devicex-proxy
 * change" where they occur.  Provenance: xvalkyrie / psychonauts2
 * graphics-prep, NOT target title evidence.
 *
 * Model: the title writes descriptors straight into memory.  Each CBV_SRV_UAV
 * or SAMPLER heap gets "shadow" memory below 4 GiB with the console's
 * descriptor stride (32 bytes for CBV_SRV_UAV, 16 for SAMPLER).  The console
 * CPU handle and the console GPU handle of a heap are both the address of its
 * shadow memory, so a handle is an address and a table is a pointer.  Slot i of
 * the shadow is slot i of a native D3D12 heap of the same type and count; the
 * native heap is the one the host uses.  devicex_xdesc_flush /
 * devicex_xdesc_bind_range decode raw descriptors into native views in that
 * slot: a V# becomes a buffer view, a T# becomes an image view from the public
 * GFX10 SQ_IMG_RSRC_WORD0..7 layout, an S# becomes a sampler from
 * SQ_IMG_SAMP_WORD0..3.  A descriptor the decoder refuses is traced (raw words
 * recorded) and a null view is written.
 *
 * All functions are thread-safe (one SRW lock).  Handles are uint64_t because
 * they are console addresses (below 4 GiB); they are not host handles.
 */
#ifndef DEVICEX_XDESC_H
#define DEVICEX_XDESC_H

#include <stdint.h>
#include <windows.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct devicex_xdesc_heap devicex_xdesc_heap; /* opaque */

typedef struct devicex_xdesc_stats {
    uint64_t flushes;
    uint64_t decoded_cbv;
    uint64_t decoded_srv;      /* buffer and image SRVs */
    uint64_t decoded_uav;      /* buffer and image UAVs */
    uint64_t decoded_image;    /* T#: public GFX10 SQ_IMG_RSRC_WORD0..7 decode */
    uint64_t decoded_sampler;  /* S#: public GFX10 SQ_IMG_SAMP_WORD0..3 decode */
    uint64_t traced_image;     /* T# descriptor words recorded, not decoded */
    uint64_t traced_sampler;   /* S# descriptor words recorded, not decoded */
    uint64_t nulls;            /* null descriptors written */
    uint64_t unknown;          /* descriptor names nothing registered / unsupported */
    uint64_t torn;             /* two reads of a slot disagreed; left for next flush */
    uint64_t native_writes;    /* native CreateX/CopyDescriptors calls made by the module */
    uint64_t bind_tables;      /* root-signature tables bound */
    uint64_t bind_tables_failed; /* blob could not be deserialized */
    uint64_t decode_refused;   /* T#/S# words refused by the public decoder (reason logged) */
} devicex_xdesc_stats;

/* One decoded public GFX10 image resource descriptor (T#,
 * SQ_IMG_RSRC_WORD0..7).  Field positions are the public gfx10-rsrc.json /
 * Mesa layout (MIT):
 *
 *   WORD0 [31:0]  BASE_ADDRESS_LO
 *   WORD1 [7:0]   BASE_ADDRESS_HI     [19:8] MIN_LOD   [28:20] FORMAT
 *   WORD1 [31:30] WIDTH_LO
 *   WORD2 [11:0]  WIDTH_HI  [27:14] HEIGHT  [31] RESOURCE_LEVEL
 *   WORD3 [2:0]   DST_SEL_X [5:3] DST_SEL_Y [8:6] DST_SEL_Z [11:9] DST_SEL_W
 *   WORD3 [15:12] BASE_LEVEL [19:16] LAST_LEVEL [24:20] SW_MODE
 *   WORD3 [27:25] BC_SWIZZLE [31:28] TYPE
 *   WORD4 [12:0]  DEPTH  [28:16] BASE_ARRAY
 *
 * The descriptor encodes a 40-bit byte address (BASE_ADDRESS_LO +
 * BASE_ADDRESS_HI<<32) inside the 48-bit console GPU VA space; `base_va` is
 * kept 64-bit and masked to 48 bits. */
typedef struct devicex_xdesc_tdesc {
    uint64_t base_va;          /* 48-bit console VA named by the descriptor */
    uint32_t format;           /* public GFX10 IMG_FORMAT code (9 bits) */
    int32_t  dxgi_format;      /* DXGI_FORMAT, -1 when there is no PC equivalent */
    uint32_t min_lod;          /* 1/256 units */
    uint32_t width;            /* texels */
    uint32_t height;
    uint32_t depth;            /* WORD4 DEPTH (last slice / last layer) */
    uint32_t base_array;
    uint32_t base_level;
    uint32_t last_level;
    uint32_t mip_levels;       /* last_level - base_level + 1 (MSAA: 1) */
    uint32_t array_size;       /* layers addressed (depth - base_array + 1) */
    uint32_t sample_count;     /* 1, or 1 << LAST_LEVEL for the MSAA types */
    uint32_t swizzle_mode;     /* WORD3 SW_MODE (AddrSwizzleMode index) */
    const char* swizzle_name;  /* "SW_LINEAR", "SW_4KB_S", ... or "SW_MODE_<n>" */
    uint32_t type;             /* SQ_RSRC_IMG_* (8..15) */
    const char* type_name;     /* "1D", "2D", "3D", "CUBE", "2D_ARRAY", ... */
    uint32_t dst_sel[4];       /* SQ_SEL_* per component (X/Y/Z/W) */
    uint32_t component_mapping;/* D3D12_SHADER_COMPONENT_MAPPING for the view */
    uint32_t valid;            /* 1 = every field decoded and has a PC view */
    char     why[96];          /* first refusal reason when valid == 0 */
} devicex_xdesc_tdesc;

/* One decoded public GFX10 sampler descriptor (S#, SQ_IMG_SAMP_WORD0..3). */
typedef struct devicex_xdesc_sdesc {
    uint32_t filter;           /* D3D12_FILTER */
    uint32_t address_u;        /* D3D12_TEXTURE_ADDRESS_MODE */
    uint32_t address_v;
    uint32_t address_w;
    uint32_t max_anisotropy;
    uint32_t comparison_func;  /* D3D12_COMPARISON_FUNC */
    float    border_color[4];
    float    min_lod;
    float    max_lod;
    float    mip_lod_bias;
    uint32_t mag_filter;       /* raw WORD2 XY_MAG_FILTER */
    uint32_t min_filter;       /* raw WORD2 XY_MIN_FILTER */
    uint32_t mip_filter;       /* raw WORD2 MIP_FILTER */
    uint32_t z_filter;         /* raw WORD2 Z_FILTER */
    uint32_t max_aniso_ratio;  /* raw WORD0 MAX_ANISO_RATIO */
    uint32_t border_color_type;/* raw WORD3 BORDER_COLOR_TYPE */
    uint32_t valid;            /* 1 = the descriptor maps to a D3D12 sampler */
    char     why[96];          /* first refusal reason when valid == 0 */
} devicex_xdesc_sdesc;

/* Decode a T#/S# without a device.  Returns 1 when every field decoded and a
 * PC view exists, 0 otherwise (out->valid/out->why are always filled). */
int devicex_xdesc_decode_tdesc(const uint32_t words[8], devicex_xdesc_tdesc* out);
int devicex_xdesc_decode_sdesc(const uint32_t words[4], devicex_xdesc_sdesc* out);

/* One traced descriptor slot (non-buffer T# or S#).  The proxy records the
 * raw words instead of guessing a layout. */
typedef struct devicex_xdesc_trace {
    uint32_t kind;             /* 1 = image T#, 2 = sampler S# */
    uint32_t heap_type;        /* D3D12_DESCRIPTOR_HEAP_TYPE */
    uint32_t index;            /* slot index in the heap */
    uint32_t word_count;       /* 4 or 8 words recorded */
    uint32_t words[8];
    uint64_t console_address;
} devicex_xdesc_trace;

/* Device used for native views.  The caller keeps it alive. */
HRESULT devicex_xdesc_init(void* device);
/* Frees every shadow heap and releases the registry.  Native heaps are the caller's. */
void devicex_xdesc_shutdown(void);

/*
 * CreateDescriptorHeap for a shader-visible or non-shader-visible CBV_SRV_UAV or
 * SAMPLER heap.  `native` is the host heap just created with the same desc.
 * Returns NULL for other types (pass those through unchanged).  On success
 * *shadow_cpu_base is what GetCPUDescriptorHandleForHeapStart returns and
 * *console_stride is what GetDescriptorHandleIncrementSize must report.
 */
devicex_xdesc_heap* devicex_xdesc_create_heap(const void* desc, void* native,
                                              void** shadow_cpu_base,
                                              uint32_t* console_stride);
/* Call when the heap's last reference goes.  Does not release `native`. */
void devicex_xdesc_destroy_heap(devicex_xdesc_heap* heap);

/* GetDescriptorHandleIncrementSize for the console: 32 or 16. */
uint32_t devicex_xdesc_increment(uint32_t type);

uint64_t devicex_xdesc_cpu_start(devicex_xdesc_heap* heap);
uint64_t devicex_xdesc_gpu_start(devicex_xdesc_heap* heap);

/* 1 if the console handle is inside a shadow heap (CPU or GPU, same range). */
int devicex_xdesc_is_shadow(uint64_t console_handle);

/* For Create*View / CreateSampler with a console CPU handle: returns 1 and
 * writes the native CPU handle to *native_out.  The slot is marked module-owned
 * (native).  Returns 0 when the handle is not a shadow slot (pass it through). */
int devicex_xdesc_native_cpu_write(uint64_t console_cpu, size_t* native_out);
/* Paired commit: after the host wrote the descriptor into the CPU handle from
 * devicex_xdesc_native_cpu_write, call this with the same console handle to
 * publish the slot into the real (possibly shader-visible) heap.  No-op for
 * non-shadow handles and heaps without a CPU mirror. */
void devicex_xdesc_native_cpu_commit(uint64_t console_cpu);
/* Same mapping without marking the slot.  Use for read-only lookups. */
int devicex_xdesc_native_cpu(uint64_t console_cpu, size_t* native_out);
/* SetGraphicsRootDescriptorTable / SetComputeRootDescriptorTable: console GPU
 * handle (the table start) to the native GPU handle of the same slot. */
int devicex_xdesc_native_gpu(uint64_t console_gpu, uint64_t* native_gpu_out);

/*
 * CopyDescriptorsSimple(count, dst, src, type) for console handles.  A raw source
 * slot is copied as its bytes (the destination decodes them on use); a native
 * source is copied with the host's CopyDescriptorsSimple.  Non-shadow handles are
 * host handles and are copied natively.
 */
void devicex_xdesc_copy(uint64_t dst_console, uint64_t src_console, uint32_t count,
                        uint32_t type);

/*
 * SetXRootDescriptorTable: the slots [first, first+count) are used as `type` by
 * the bound root signature range.  Records the kind and decodes those slots now
 * if they changed.
 */
void devicex_xdesc_bind_range(uint64_t console_first, uint32_t count, uint32_t range_type);

/*
 * Bind a whole descriptor table from a serialized root-signature blob: find root
 * parameter `param_index`, and for each of its descriptor ranges call
 * devicex_xdesc_bind_range with the right kind and stride.  `blob` is the
 * PC-valid root-signature container the proxy created.  Returns S_OK, or
 * E_INVALIDARG when the blob is not deserializable / the parameter is not a
 * table (the caller then leaves the slots undecoded, i.e. null views).
 */
HRESULT devicex_xdesc_bind_table(const void* blob, size_t blob_size,
                                 uint32_t param_index, uint64_t console_first);

/*
 * Before ExecuteCommandLists: decodes every slot the title wrote since the last
 * flush, in the given native heaps (native pointers as the title bound them), or
 * in all heaps when heaps is NULL or n is 0.  Uses GetWriteWatch on the shadow
 * memory.
 */
void devicex_xdesc_flush(void* const* native_heaps, uint32_t n);

/*
 * Registry of resources the title knows by console address.
 * devicex_xdesc_register_buffer: the title's address `console_va` is the first
 *   byte of `resource`; `gpu_base` is the PC GPU VA that corresponds to
 *   `console_va` (for a placed allocation this is backing VA + xmem offset).
 *   The module AddRefs the resource.
 * devicex_xdesc_register_texture: `console_addr` is the base address a T# names.
 *   Shape (format, mips, dimension) is taken from the resource's own desc.
 * devicex_xdesc_unregister: removes every entry at that address and releases it.
 */
void devicex_xdesc_register_buffer(uint64_t console_va, uint64_t size,
                                   void* resource, uint64_t gpu_base);
void devicex_xdesc_register_texture(uint64_t console_addr, void* resource);
void devicex_xdesc_unregister(uint64_t console_addr);
/* Look up the resource registered at a console texture address (a T# base).
 * Returns 1 and writes *resource (borrowed, no AddRef) when found, 0 otherwise.
 * devicex_logical's publish path uses this so a T# whose base names nothing
 * registered is a refusal, never a guess. */
int devicex_xdesc_lookup_texture(uint64_t console_addr, void** resource);

void devicex_xdesc_get_stats(devicex_xdesc_stats* out);

/* Non-buffer T#/S# descriptor-word trace (ring).  The default behaviour is to
 * decode the public GFX10 SQ_IMG_RSRC_WORD0..7 / SQ_IMG_SAMP_WORD0..3 layout
 * into a native view.  A descriptor the decoder refuses (unknown format,
 * unregistered address, incompatible resource) is traced and a null view is
 * written.  devicex_xdesc_set_decode_image/_sampler(0) turn the decoder off
 * (trace-only), and devicex_xdesc_set_assume_image/_sampler are retained as
 * aliases. */
void devicex_xdesc_set_decode_image(int enabled);
void devicex_xdesc_set_decode_sampler(int enabled);
void devicex_xdesc_set_assume_image(int enabled);
void devicex_xdesc_set_assume_sampler(int enabled);
/* Diagnostic stderr logging (one line per reason).  Off by default; the proxy
 * enables it only for DEVICEX_FLAG_LOG_STDERR. */
void devicex_xdesc_set_log(int enabled);
uint32_t devicex_xdesc_trace_count(void);
int devicex_xdesc_trace_get(uint32_t index, devicex_xdesc_trace* out);
void devicex_xdesc_trace_clear(void);

#ifdef __cplusplus
}
#endif

#endif /* DEVICEX_XDESC_H */
