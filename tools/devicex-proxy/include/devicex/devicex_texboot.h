/* devicex_texboot.h -- Xbox-tiled placed textures -> native DEFAULT shadow.
 *
 * The detiling model is tools/texture-boot's: an Xbox (AMD GFX10/RDNA2) swizzled
 * surface cannot be uploaded as-is, so a native DEFAULT shadow texture is created
 * on PC and the console bytes are detiled into a linear buffer that matches
 * GetCopyableFootprints, then uploaded (devicex_cpuup).  This module does NOT
 * re-derive the swizzle: it calls tools/texture-boot/native (a C port of
 * tools/detile/gfx10.py's AddrLib subset) as the built-in detile service, and a
 * host callback (devicex_proxy_set_detile) can override it.
 *
 * devicex-proxy does NOT use OpenExistingHeapFromAddress for UNKNOWN-layout
 * textures: the shadow is a committed DEFAULT resource with the PC layout, and
 * only a linear detiled copy is uploaded.
 *
 * Provenance: tools/texture-boot / tools/detile / AMD AddrLib (MIT); see their
 * NOTICE.md.  Not target title evidence.  This file is original to devicex-proxy.
 */
#ifndef DEVICEX_TEXBOOT_H
#define DEVICEX_TEXBOOT_H

#include <stdint.h>
#include <windows.h>

#include "devicex/devicex_proxy.h"   /* devicex_detile_fn */

#ifdef __cplusplus
extern "C" {
#endif

/* One PC upload subresource: the exact D3D12_PLACED_SUBRESOURCE_FOOTPRINT the
 * shadow was created with, plus its row count.  The detile service fills rows
 * at `row_pitch`, `row_size` bytes each, starting at `offset`. */
typedef struct devicex_texboot_subresource {
    uint64_t offset;          /* byte offset in the linear upload buffer */
    uint32_t row_pitch;       /* bytes between rows */
    uint32_t rows;            /* block/texel rows */
    uint64_t row_size;        /* bytes used in each row */
} devicex_texboot_subresource;

typedef struct devicex_texboot_plan {
    uint32_t struct_size;
    uint32_t format;              /* DXGI_FORMAT */
    uint32_t dimension;           /* D3D12_RESOURCE_DIMENSION */
    uint32_t xbox_layout;         /* the guest Layout code */
    uint64_t width;
    uint32_t height;
    uint32_t depth_or_array_size;
    uint32_t mip_levels;
    uint32_t ext_0x34;            /* Xbox-only desc word */
    uint64_t footprint_total;     /* GetCopyableFootprints total (linear upload size) */
    uint32_t subresources;
    uint32_t pc_layout;           /* D3D12_TEXTURE_LAYOUT used for the shadow */
    /* version 2 tail (append-only): what the detile service needs to know about
     * the console surface.  `subresource_table` points at the array the caller
     * supplied to devicex_texboot_plan_for2 and is valid for the duration of
     * the detile call.  `subresources` above is the legacy count. */
    uint32_t subresource_count;   /* == GetCopyableFootprints count */
    uint32_t mode_index;          /* AddrSwizzleMode index (layout & 0xFF), 0 unknown */
    uint32_t mode_supported;      /* 1 = the built-in model implements the mode */
    uint32_t layout_known;        /* 1 = the layout is a named Xbox code */
    uint64_t tiled_size;          /* exact console surface size, 0 = not modelled */
    const devicex_texboot_subresource* subresource_table;
    char     layout_name[32];     /* e.g. "SW_4KB_S", or "unknown" */
    char     mode_name[32];       /* model name, e.g. "SW_4K_S" */
    char     mode_reason[96];     /* why an unsupported mode is refused */
} devicex_texboot_plan;

/* Fill a plan from a resource desc.  Returns S_OK, E_INVALIDARG for a
 * non-texture / unsupported shape, or E_POINTER for a missing argument. */
HRESULT devicex_texboot_plan_for(void* device, const void* desc,
                                 devicex_texboot_plan* out);

/* As devicex_texboot_plan_for, and additionally fills the PC upload
 * subresource table (the detile service's destination layout) and the named
 * console mode / exact tiled size.  `subs` may be NULL for planning only. */
HRESULT devicex_texboot_plan_for2(void* device, const void* desc,
                                  devicex_texboot_plan* out,
                                  devicex_texboot_subresource* subs,
                                  uint32_t sub_capacity);

/* Re-resolve the named mode / exact tiled size after the caller sets
 * plan->xbox_layout (plan_for2 resolved it from the desc's raw Layout, which
 * the proxy has already rewritten to UNKNOWN). */
void devicex_texboot_resolve(devicex_texboot_plan* plan);

/* Create the native DEFAULT shadow texture for `desc` with Layout UNKNOWN and no
 * RT/DS/UAV flags.  *out_resource owns one reference. */
HRESULT devicex_texboot_create_shadow(void* device, const void* desc, void** out_resource);

/* Invoke a detile callback.  Returns 0 on success, or E_NOTIMPL when no
 * callback is supplied (fail closed). */
int32_t devicex_texboot_detile(devicex_detile_fn fn, void* user,
                               const devicex_texboot_plan* plan, const void* tiled,
                               void* linear);

/* The built-in detile service: tools/texture-boot/native's GFX10 model, driven
 * by the plan's mode/format/subresources.  `user` is unused (may be NULL).
 * Returns 0, E_NOTIMPL for an unsupported mode/format, or E_INVALIDARG when the
 * plan lacks the subresource table. */
int32_t DEVICEX_CALL devicex_texboot_detile_default(void* user,
                                                    const devicex_texboot_plan* plan,
                                                    const void* tiled, void* linear);

#ifdef __cplusplus
}
#endif

#endif /* DEVICEX_TEXBOOT_H */
