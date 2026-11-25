/* devicex_logical.h -- host-side Space 0..8 binder for a `--logical-hlsl` module.
 *
 * A module translated by tools/shader-translate/leonida_hlsl.py --logical-hlsl
 * declares this descriptor ABI (see external-translator-HLSL.md, "Descriptor ABI of a
 * logical module"):
 *
 *   space 7  t9  %va_map    ByteAddressBuffer   uint mask; then entries of 4
 *                                              uints {va_page, heap_dword_base,
 *                                              0, 0}
 *   space 7  u10 %va_heap   RWByteAddressBuffer the mapped GPU VA window,
 *                                              addressed in dwords
 *   space 7  u11 %user_data RWByteAddressBuffer s0..s31 + 4 scalars (the
 *                                              push-constant block)
 *   space 7  t2  %desc_map  ByteAddressBuffer   uint mask; then entries of 10
 *                                              uints {key[0..7], index, pad}
 *   space 0..6  unbounded Texture2D / SamplerState arrays (%images t0,
 *               %images_arr t3, %images_1d t5, %images_3d t6, %simages u4,
 *               %simages3d u7, storage-view arrays u8..)
 *   space 8     unbounded SamplerComparisonState array -- the comparison
 *               twin a mixed-use module samples; bound to the second half
 *               of the same SAMPLER heap, indexed by the same S# indices
 *
 * This module owns the unified root signature for that ABI, the four space-7
 * buffers, the shader-visible descriptor heaps, and the code that turns a
 * decoded devicex_xdesc T#/S# into a view plus a %desc_map entry.  Nothing here
 * is a semantic claim about the translated arithmetic: the tables are filled
 * from what the host knows (registered guest VAs, decoded descriptors) and a
 * resource the host cannot name is refused, never guessed.
 *
 * Probe algorithms (exactly the translator's, rdna2spirv.py):
 *   %va_map    h = (2166136261 ^ va_page) * 16777619;
 *              for k in 0..7: slot = (h + k) & mask; key = map[1 + 4*slot];
 *                             base = map[2 + 4*slot];
 *                             if key == va_page -> index = base + off;
 *              a miss yields index 0 (the fallback entry, zeroed here).
 *   %desc_map  h = FNV-1a over the 8 descriptor dwords;
 *              for k in 0..7: slot = (h + k) & mask;
 *                             if map[1 + 10*slot .. 8 + 10*slot] == key
 *                                 -> index = map[10 + 10*slot];
 *              a miss yields index 0.
 *
 * This file is a clean-room source file.  It contains no Microsoft or AMD code.
 */
#ifndef DEVICEX_LOGICAL_H
#define DEVICEX_LOGICAL_H

#include <stddef.h>
#include <stdint.h>
#include <windows.h>

#include "devicex/devicex_xdesc.h"

#ifdef __cplusplus
extern "C" {
#endif

#define DEVICEX_LOGICAL_VERSION 1u
#define DEVICEX_LOGICAL_DESC_VERSION 1u

/* ---- the ABI the translator emits ------------------------------------- */
#define DEVICEX_LOGICAL_SPACE            7u
/* Register space of the comparison-sampler bank.  A translated module that
 * uses one SPIR-V sampler for both regular and *Cmp sampling declares a
 * SamplerState twin array in space 8; it indexes it with the same decoded
 * S# indices the space-0 bank uses. */
#define DEVICEX_LOGICAL_COMPARISON_SAMPLER_SPACE 8u
#define DEVICEX_LOGICAL_VA_MAP_REG       9u
#define DEVICEX_LOGICAL_VA_HEAP_REG      10u
#define DEVICEX_LOGICAL_USER_REG         11u
#define DEVICEX_LOGICAL_DESC_MAP_REG     2u

#define DEVICEX_LOGICAL_PAGE_SHIFT       22u
#define DEVICEX_LOGICAL_PAGE_BYTES       (1ull << DEVICEX_LOGICAL_PAGE_SHIFT)
#define DEVICEX_LOGICAL_VA_PROBES        8u
#define DEVICEX_LOGICAL_VA_ENTRY_DWORDS  4u
#define DEVICEX_LOGICAL_USER_SGPRS       32u
#define DEVICEX_LOGICAL_USER_DWORDS      36u   /* s0..s31 + base_lo/hi, code_lo/hi */
#define DEVICEX_LOGICAL_DESC_PROBES      8u
#define DEVICEX_LOGICAL_DESC_ENTRY_DWORDS 10u
#define DEVICEX_LOGICAL_DESC_KEY_DWORDS  8u

/* Register spaces that carry an unbounded image/UAV array (0..6).  Sampler
 * arrays are separate: space 0 is the existing SamplerState ABI and space 8
 * (DEVICEX_LOGICAL_COMPARISON_SAMPLER_SPACE) is the comparison bank. */
#define DEVICEX_LOGICAL_UNBOUNDED_SPACES 7u

/* Default sizes.  A "4 MiB page table" is mask 2^18-1: 262,144 entries of 4
 * uints plus the mask dword. */
/* Requested %va_map size; the binder rounds the entry count down to a power of
 * two, so the effective size is 4 + 16 * 262,144 = 4,194,308 bytes (a 4 MiB
 * page table with mask 262143). */
#define DEVICEX_LOGICAL_VA_MAP_DEFAULT_BYTES   (4u * 1024u * 1024u + 16u)
/* The %va_heap window on a hardware GPU: 64 page slots of 4 MiB.  A module
 * that touches more distinct 4 MiB guest pages than this needs a larger
 * devicex_logical_desc.va_heap_bytes.  WARP and the tests use the small
 * override below instead of holding a quarter of a gigabyte of UMA. */
#define DEVICEX_LOGICAL_VA_HEAP_DEFAULT_BYTES  (256u * 1024u * 1024u)
#define DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES    (16u * 1024u * 1024u)
#define DEVICEX_LOGICAL_DESC_MAP_DEFAULT_BYTES (4u + 40u * 16384u)
#define DEVICEX_LOGICAL_USER_BYTES             256u

/* Root parameter indices of the unified root signature.  Space 7 is split into
 * one bounded SRV table (t2..t9), one bounded UAV table (u10..u13) and the
 * unbounded per-space tables; the sampler heap gets two tables: space 0 (the
 * existing sampler ABI) and space 8 (the comparison bank, bound at the second
 * half of the same heap).
 *
 * Indices 0..11 are the original twelve tables and keep exactly the ranges and
 * heap slots they had, so a host that binds by index and every published
 * descriptor stay valid.  The translator's documented ABI (external-translator-HLSL.md,
 * "PSO creation") also declares SRV/UAV/CBV ranges for every register space
 * 0..18; indices 12..57 add the ranges the original twelve did not cover:
 *
 *   12..17  UAV  space 0..5   (u0..u31 of each space; %simages u4 space 4,
 *                              %simages3d u7 space 5)
 *   18..28  UAV  space 8..18  (%stv* storage-view arrays, one space each)
 *   29..39  SRV  space 8..18  (reserved: the translator uses these for UAVs
 *                              today, but a module may declare SRVs there)
 *   40..57  CBV  space 1..18  (b0..b31 of each space)
 *
 * CBV space 0 (index 9) widened from b0 alone to b0..b31 in place: slot 0 of
 * that range is still b0, so nothing that published b0 moved.  Every table
 * costs one DWORD of the 64-DWORD root-signature budget, so 58 tables = 58. */
#define DEVICEX_LOGICAL_PARAM_SRV_SPACE0  0u
#define DEVICEX_LOGICAL_PARAM_SRV_SPACE1  1u
#define DEVICEX_LOGICAL_PARAM_SRV_SPACE2  2u
#define DEVICEX_LOGICAL_PARAM_SRV_SPACE3  3u
#define DEVICEX_LOGICAL_PARAM_SRV_SPACE4  4u
#define DEVICEX_LOGICAL_PARAM_SRV_SPACE5  5u
#define DEVICEX_LOGICAL_PARAM_UAV_SPACE6  6u
#define DEVICEX_LOGICAL_PARAM_SRV_SPACE7  7u
#define DEVICEX_LOGICAL_PARAM_UAV_SPACE7  8u
#define DEVICEX_LOGICAL_PARAM_CBV_SPACE0  9u
#define DEVICEX_LOGICAL_PARAM_SAMPLERS    10u
#define DEVICEX_LOGICAL_PARAM_COMPARISON_SAMPLERS 11u
/* Extra ranges, appended so the original indices never move. */
#define DEVICEX_LOGICAL_PARAM_UAV_SPACE0  12u
#define DEVICEX_LOGICAL_PARAM_UAV_SPACE8  18u
#define DEVICEX_LOGICAL_PARAM_SRV_SPACE8  29u
#define DEVICEX_LOGICAL_PARAM_CBV_SPACE1  40u
#define DEVICEX_LOGICAL_PARAM_COUNT       58u

/* Highest register space the unified signature covers (the translator's
 * LOGICAL_SPACES - 1).  Spaces 8..18 hold one storage-view array each. */
#define DEVICEX_LOGICAL_LAST_SPACE        18u
/* Registers covered per class in every table (the translator's
 * LOGICAL_REGISTERS). */
#define DEVICEX_LOGICAL_SPACE_REGISTERS   32u

/* Per-space capacity of the unbounded tables (the table is unbounded in the
 * root signature; the host publishes at most this many descriptors). */
#define DEVICEX_LOGICAL_SPACE_CAPACITY    64u

typedef struct devicex_logical_binder devicex_logical_binder;

/* Optional warning sink.  The binder calls it when a host action could not be
 * served faithfully and a human should see why: today, when a %va_map publish
 * is refused because all 8 probe slots of a page's FNV-1a bucket already hold
 * other pages (the "ninth page" bucket limit).  The proxy points this at its
 * trace.jsonl writer, so the warning lands in the run's trace; a host without a
 * trace leaves it unset.  `event` is a stable short name, `detail` a sentence. */
typedef void (*devicex_logical_warn_fn)(void* user, const char* event,
                                        const char* detail);
void devicex_logical_set_warn_sink(devicex_logical_binder* binder,
                                   devicex_logical_warn_fn fn, void* user);

/* devicex_logical_desc.view_flags values. */
/* Space-7 buffers are viewed as raw ByteAddressBuffer/RWByteAddressBuffer
 * (DXGI_FORMAT_R32_TYPELESS + BUFFER_SRV_FLAG_RAW / BUFFER_UAV_FLAG_RAW) --
 * the view kind a --logical-hlsl module's %va_map/%desc_map/%va_heap/
 * %user_data declarations require.  0 keeps the legacy typed R32_UINT
 * views for the typed probes. */
#define DEVICEX_LOGICAL_VIEW_RAW_SPACE7 0x1u

typedef struct devicex_logical_desc {
    uint32_t struct_size;
    uint32_t version;
    uint32_t va_map_bytes;      /* 0 = DEVICEX_LOGICAL_VA_MAP_DEFAULT_BYTES */
    uint32_t va_heap_bytes;     /* 0 = 256 MiB on a hardware GPU, 16 MiB on WARP */
    uint32_t desc_map_bytes;    /* 0 = DEVICEX_LOGICAL_DESC_MAP_DEFAULT_BYTES */
    uint32_t user_bytes;        /* 0 = DEVICEX_LOGICAL_USER_BYTES */
    uint32_t view_flags;        /* DEVICEX_LOGICAL_VIEW_*, 0 = legacy typed views */
    uint32_t reserved[1];
} devicex_logical_desc;

/* Create a binder for `device` (a real PC ID3D12Device).  The binder creates
 * the root signature, the four space-7 buffers, a shader-visible CBV_SRV_UAV
 * heap, a SAMPLER heap and a private upload/readback queue.  Returns S_OK,
 * E_POINTER, E_INVALIDARG or E_OUTOFMEMORY. */
HRESULT devicex_logical_create(void* device, const devicex_logical_desc* desc,
                               devicex_logical_binder** out);
void devicex_logical_destroy(devicex_logical_binder* binder);

/* The %va_heap default the binder picks for `device` when
 * devicex_logical_desc.va_heap_bytes is 0: DEVICEX_LOGICAL_VA_HEAP_DEFAULT_BYTES
 * on a discrete hardware GPU and DEVICEX_LOGICAL_VA_HEAP_SMALL_BYTES on WARP or
 * another UMA adapter.  Setting environment DEVICEX_LOGICAL_SMALL_VA_HEAP=1
 * forces the small window on any adapter (below desc.va_heap_bytes, which
 * still wins when nonzero).  Exposed so a host (and the tests) can size a desc
 * without allocating the window first. */
uint32_t devicex_logical_default_va_heap_bytes(void* device);

/* The unified root signature (ID3D12RootSignature*).  A PSO built from a
 * `--logical-hlsl` module must be created with this, not with the guest's. */
void* devicex_logical_root_signature(devicex_logical_binder* binder);

/* Set the root signature, the descriptor heaps and every root descriptor table
 * on a command list (ID3D12GraphicsCommandList*).  `graphics` != 0 uses
 * SetGraphicsRootSignature / SetGraphicsRootDescriptorTable, 0 uses the compute
 * equivalents, so one call covers either pipeline and the debug layer never
 * sees a graphics root call on a compute list. */
HRESULT devicex_logical_bind(devicex_logical_binder* binder, void* command_list,
                             uint32_t graphics);

/* Convenience for a borrowed native direct command list: identical to
 * devicex_logical_bind(binder, command_list, 1).  Uploaded %user_data reaches
 * the shader as the space-7 u11 buffer, not as root constants -- the unified
 * signature has only descriptor tables.  Returns E_POINTER on NULL,
 * E_INVALIDARG on a non-DIRECT list type. */
HRESULT devicex_logical_bind_graphics(devicex_logical_binder* binder,
                                      void* command_list);

/* Rewrite a D3D12_PIPELINE_STATE_STREAM_DESC for a --logical-hlsl module: the
 * ROOT_SIGNATURE subobject is replaced in place with the binder's signature
 * (root_signature NULL selects the binder's own), or appended when the stream
 * names none.  *out_desc receives one heap block laid out as
 * {SizeInBytes, pPipelineStateSubobjectStream} followed by the subobject
 * bytes; free it with devicex_logical_stream_desc_free().  The caller's
 * stream is never written; a stream that cannot be walked fails
 * E_INVALIDARG. */
HRESULT devicex_logical_stream_desc(devicex_logical_binder* binder,
                                    void* root_signature, const void* desc,
                                    void** out_desc);
void devicex_logical_stream_desc_free(void* desc);

/* ---- %va_map: guest GPU VA page table -------------------------------- */

typedef struct devicex_logical_va_range {
    uint64_t va;      /* first guest GPU VA (4 MiB page aligned) */
    uint64_t size;    /* bytes; every page it touches is published */
} devicex_logical_va_range;

/* Publish every 4 MiB page in the ranges into %va_map.  Each page gets the next
 * free 4 MiB slot of %va_heap; the entry {va_page, heap_dword_base, 0, 0} is
 * written into the 8 probe slots its FNV-1a bucket probes.  Returns the number
 * of pages published, or -1 when the table is full or a probe bucket already
 * holds 8 other pages (refused, never overwritten). */
int32_t devicex_logical_va_publish(devicex_logical_binder* binder,
                                   const devicex_logical_va_range* ranges,
                                   uint32_t count);
/* Drop every mapping.  The fallback entry (dword 0 of %va_heap) stays zero. */
void devicex_logical_va_clear(devicex_logical_binder* binder);
/* Drop every %desc_map entry so a reused per-draw binder starts clean. */
void devicex_logical_desc_map_clear(devicex_logical_binder* binder);
/* The CPU mirror of %va_heap (va_heap_bytes long) and its size.  Write here,
 * then call devicex_logical_va_heap_commit() to publish it to the GPU. */
void* devicex_logical_va_heap_ptr(devicex_logical_binder* binder);
uint64_t devicex_logical_va_heap_bytes(devicex_logical_binder* binder);
/* Byte offset of the %va_heap page holding `va`, or ~0 when this binder has no
 * mapping for it.  A shared/leased heap gives pages arbitrary slots, so a host
 * that copies guest windows must use this instead of assuming page index 0/1. */
uint64_t devicex_logical_va_heap_offset(devicex_logical_binder* binder,
                                        uint64_t va);
/* The CPU mirror of %va_map / %desc_map (read-only use; the binder owns them). */
const void* devicex_logical_va_map_ptr(devicex_logical_binder* binder);
const void* devicex_logical_desc_map_ptr(devicex_logical_binder* binder);
uint32_t devicex_logical_va_map_entries(devicex_logical_binder* binder);
uint32_t devicex_logical_desc_map_entries(devicex_logical_binder* binder);

/* Upload the CPU mirror of %va_map / %desc_map / %user_data, or of %va_heap, to
 * the GPU and wait for the copy to complete.  va_heap_commit also puts %va_heap
 * in the UAV state a dispatch needs. */
HRESULT devicex_logical_va_heap_commit(devicex_logical_binder* binder);
/* Mark [offset, offset+bytes) of the %va_heap mirror as written so commit
 * uploads only that range (unmarked writes fall back to a full upload). */
void devicex_logical_va_heap_mark(devicex_logical_binder* binder, uint64_t offset,
                                  uint64_t bytes);
HRESULT devicex_logical_tables_commit(devicex_logical_binder* binder);
/* Copy %va_heap back from the GPU into the CPU mirror and wait. */
HRESULT devicex_logical_va_heap_readback(devicex_logical_binder* binder);

/* ---- %user_data: s0..s31 + 4 scalars -------------------------------- */
/* `count` is clamped to DEVICEX_LOGICAL_USER_DWORDS; the tail is zeroed. */
HRESULT devicex_logical_user_data(devicex_logical_binder* binder,
                                  const uint32_t* dwords, uint32_t count);
/* Record %va_heap + %va_map + %desc_map + %user_data uploads directly onto an
 * open guest ID3D12GraphicsCommandList, avoiding per-draw synchronous GPU waits.
 * Falls back to synchronous commit when cmdlist is NULL or staging is exceeded. */
HRESULT devicex_logical_commit_on_list(devicex_logical_binder* binder,
                                       void* cmdlist,
                                       const uint32_t* dwords, uint32_t count);
/* Clamp ExecuteIndirect argument buffer on the GPU before execution so
 * skipped compute passes cannot cause a GPU TDR.  kind: 0=Draw, 1=DrawIndexed,
 * 2=Dispatch.  Returns 1 if clamp dispatch was recorded, 0 if skipped. */
int devicex_logical_clamp_indirect(void* device, void* cmdlist,
                                   void* args_resource, uint64_t args_offset,
                                   uint32_t byte_stride, uint32_t max_count,
                                   uint32_t kind);

/* ---- spaces 0..6 and %desc_map -------------------------------------- */

/* Create the SRV for a decoded T# at (space, register) and publish its
 * %desc_map entry.  `resource` is the PC ID3D12Resource the T# base names.
 * Returns the bindless index, or 0 when refused (why is filled).  Index 0 is a
 * legitimate array element (space 0 t0, space 5 u7, ...) and is also what a
 * %desc_map miss yields, so a caller that must tell the two apart treats an
 * empty `why` as success. */
uint32_t devicex_logical_image(devicex_logical_binder* binder, uint32_t space,
                               uint32_t reg, const devicex_xdesc_tdesc* tdesc,
                               const uint32_t words[8], void* resource,
                               char* why, size_t why_size);
/* Create the UAV (storage view) for a decoded T# at (space, register) and
 * publish its %desc_map entry.  Spaces 0..5 and 8..18 take the same register
 * bases as their SRV twins (space 4 base 4, space 5 base 7, spaces 8..18 base
 * 0); space 6 is the first storage-view array (base 8) and space 7 covers the
 * u10..u13 buffer range.  `resource` must already be in a writable state when
 * the dispatch runs -- the binder does not transition it.  Returns the bindless
 * index, or 0 when refused (why is filled); index 0 is a legitimate array
 * element, so an empty `why` means published. */
uint32_t devicex_logical_storage_image(devicex_logical_binder* binder, uint32_t space,
                                       uint32_t reg, const devicex_xdesc_tdesc* tdesc,
                                       const uint32_t words[8], void* resource,
                                       char* why, size_t why_size);
/* Create a constant-buffer view at (space, register) for `gpu_va`, the PC GPU
 * address of a buffer whose size is `size` bytes (rounded up to 256, capped at
 * 64 KiB as D3D12 requires).  Space 0 keeps b0 at its original slot; the other
 * spaces take b0..b31.  Returns 1 on success, 0 when the range is not in the
 * root signature.  A host that resolves the guest's root CBV address itself
 * uses this instead of relying on the descriptor heap. */
int devicex_logical_constant_buffer(devicex_logical_binder* binder, uint32_t space,
                                    uint32_t reg, uint64_t gpu_va, uint32_t size,
                                    char* why, size_t why_size);
/* Create the sampler for a decoded S# at (space, register).  Samplers live in
 * the SAMPLER heap; `space` selects the table.  space 0 writes the decoded
 * sampler at slot `reg` and also mirrors a comparison variant of it (same
 * decoded fields, comparison filter bit set) into the space-8 bank at the
 * same index, so a mixed-use module's two arrays stay coherent.  space 8
 * (DEVICEX_LOGICAL_COMPARISON_SAMPLER_SPACE) writes only the comparison bank
 * slot -- an explicit override for a host that publishes the two banks from
 * different S# words.  Other spaces are refused.  Returns 1 on success. */
int devicex_logical_sampler(devicex_logical_binder* binder, uint32_t space,
                            uint32_t reg, const devicex_xdesc_sdesc* sdesc,
                            char* why, size_t why_size);

/* The high-level path: decode the raw T#/S# with devicex_xdesc, look the
 * resource up in the devicex_xdesc registry, create the view and publish the
 * %desc_map entry.  A descriptor whose base address names nothing registered is
 * refused (returns 0), which is the "missing resource" refusal. */
uint32_t devicex_logical_publish_tdesc(devicex_logical_binder* binder,
                                       uint32_t space, uint32_t reg,
                                       const uint32_t words[8],
                                       char* why, size_t why_size);
/* The same for a storage view: decode the T# as a UAV, look the resource up and
 * call devicex_logical_storage_image(). */
uint32_t devicex_logical_publish_udesc(devicex_logical_binder* binder,
                                       uint32_t space, uint32_t reg,
                                       const uint32_t words[8],
                                       char* why, size_t why_size);
uint32_t devicex_logical_publish_sdesc(devicex_logical_binder* binder,
                                       uint32_t space, uint32_t reg,
                                       const uint32_t words[4],
                                       char* why, size_t why_size);

/* Write one %desc_map entry for the 8 descriptor dwords and return its index. */
uint32_t devicex_logical_desc_map_put(devicex_logical_binder* binder,
                                      const uint32_t words[8], uint32_t index);

/* ---- statistics ------------------------------------------------------ */
typedef struct devicex_logical_stats {
    uint32_t struct_size;
    uint32_t version;
    uint32_t pages_published;    /* %va_map pages live */
    uint32_t page_collisions;    /* publishes refused (bucket saturated / full) */
    uint32_t images_created;     /* SRVs created from a decoded T# */
    uint32_t samplers_created;   /* samplers created from a decoded S# */
    uint32_t desc_entries;       /* %desc_map entries written */
    uint32_t desc_refusals;      /* descriptors refused (missing resource etc.) */
    uint32_t unbounded_ranges;   /* unbounded ranges in the root signature */
    uint32_t root_parameters;    /* root parameters in the root signature */
    uint32_t root_signature_dwords;
    uint32_t va_map_bytes;
    uint32_t va_heap_bytes;
    uint32_t desc_map_bytes;
    uint32_t uploads;            /* GPU uploads performed */
    uint32_t readbacks;          /* %va_heap readbacks performed */
    uint32_t binds;              /* command lists bound */
    uint32_t reserved[3];
} devicex_logical_stats;
#define DEVICEX_LOGICAL_STATS_VERSION 1u
int devicex_logical_get_stats(devicex_logical_binder* binder,
                              devicex_logical_stats* out);

#ifdef __cplusplus
}
#endif

#endif /* DEVICEX_LOGICAL_H */
