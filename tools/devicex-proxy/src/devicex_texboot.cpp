/*
 * devicex_texboot.cpp -- Xbox-tiled placed textures -> native DEFAULT shadow.
 *
 * Original to devicex-proxy.  The detiling itself is tools/texture-boot's job
 * (see include/devicex/devicex_texboot.h): this file plans the PC footprint,
 * creates the committed DEFAULT shadow, and dispatches to the host detile
 * callback or to the built-in native GFX10 model in
 * tools/texture-boot/native (a C port of tools/detile/gfx10.py).
 *
 * Provenance: tools/texture-boot / tools/detile / AMD AddrLib (MIT).  Not target title
 * evidence.
 */
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <d3d12.h>

#include <cstdio>
#include <cstring>

#include "devicex/devicex_texboot.h"
#include "texboot_native.h"

/* Mirror of the devicex-proxy desc field offsets (the proxy passes raw console
 * desc bytes).  D3D12_RESOURCE_DESC is the public PC layout. */
#define TB_DIMENSION 0x00
#define TB_WIDTH     0x10
#define TB_HEIGHT    0x18
#define TB_DEPTH     0x1C
#define TB_MIPS      0x1E
#define TB_FORMAT    0x20
#define TB_SAMPLE    0x24
#define TB_LAYOUT    0x2C
#define TB_FLAGS     0x30
#define TB_EXT34     0x34
#define TB_BYTES     0x34

/* The two subresource records are field-for-field identical; the native model
 * is fed the caller's array directly. */
static_assert(sizeof(devicex_texboot_subresource) == sizeof(tb_upload_subresource),
              "subresource records must match the native model");
static_assert(sizeof(devicex_texboot_plan) >= 0x58, "plan version 2 tail");

static void tb_read_desc(const void* desc_raw, D3D12_RESOURCE_DESC* desc)
{
    const unsigned char* raw = (const unsigned char*)desc_raw;
    std::memset(desc, 0, sizeof(*desc));
    std::memcpy(&desc->Dimension, raw + TB_DIMENSION, 4);
    std::memcpy(&desc->Width, raw + TB_WIDTH, 8);
    std::memcpy(&desc->Height, raw + TB_HEIGHT, 4);
    std::memcpy(&desc->DepthOrArraySize, raw + TB_DEPTH, 2);
    std::memcpy(&desc->MipLevels, raw + TB_MIPS, 2);
    std::memcpy(&desc->Format, raw + TB_FORMAT, 4);
    std::memcpy(&desc->SampleDesc.Count, raw + TB_SAMPLE, 4);
    std::memcpy(&desc->Layout, raw + TB_LAYOUT, 4);
    std::memcpy(&desc->Flags, raw + TB_FLAGS, 4);
}

/* Resolve the console layout/format and, when the native model covers it, the
 * exact tiled size.  Leaves the plan's mode fields set either way. */
extern "C" void devicex_texboot_resolve(devicex_texboot_plan* plan)
{
    tb_mode mode;
    tb_format format;
    plan->mode_index = 0;
    plan->mode_supported = 0;
    plan->layout_known = 0;
    plan->tiled_size = 0;
    std::strcpy(plan->layout_name, "unknown");
    plan->mode_name[0] = 0;
    plan->mode_reason[0] = 0;
    if (plan->xbox_layout < 0x100u) return;
    if (!tb_mode_from_layout(plan->xbox_layout, &mode)) {
        std::snprintf(plan->mode_reason, sizeof(plan->mode_reason),
                      "layout 0x%X is outside the Xbox 0x100..0x1FF range",
                      plan->xbox_layout);
        return;
    }
    plan->layout_known = 1;
    plan->mode_index = mode.mode_index;
    plan->mode_supported = mode.supported;
    std::snprintf(plan->layout_name, sizeof(plan->layout_name), "%s", mode.name);
    std::snprintf(plan->mode_name, sizeof(plan->mode_name), "%s", mode.model);
    std::snprintf(plan->mode_reason, sizeof(plan->mode_reason), "%s", mode.reason);
    if (!mode.supported) return;
    if (plan->dimension != (uint32_t)D3D12_RESOURCE_DIMENSION_TEXTURE2D &&
        plan->dimension != (uint32_t)D3D12_RESOURCE_DIMENSION_TEXTURE3D) {
        std::snprintf(plan->mode_reason, sizeof(plan->mode_reason),
                      "the native model covers 2-D and 3-D surfaces only");
        plan->mode_supported = 0;
        return;
    }
    if (!tb_format_from_dxgi(plan->format, &format)) {
        std::snprintf(plan->mode_reason, sizeof(plan->mode_reason),
                      "DXGI format %u has no element shape in the native model",
                      plan->format);
        plan->mode_supported = 0;
        return;
    }
    if (plan->dimension == (uint32_t)D3D12_RESOURCE_DIMENSION_TEXTURE3D) {
        plan->tiled_size = tb_tiled_size3d((uint32_t)plan->width, plan->height,
                                           plan->depth_or_array_size,
                                           plan->mip_levels ? plan->mip_levels : 1u,
                                           &mode, &format);
    } else {
        plan->tiled_size = tb_tiled_size((uint32_t)plan->width, plan->height,
                                         plan->mip_levels ? plan->mip_levels : 1u,
                                         plan->depth_or_array_size ? plan->depth_or_array_size : 1u,
                                         &mode, &format);
    }
    if (!plan->tiled_size) {
        std::snprintf(plan->mode_reason, sizeof(plan->mode_reason),
                      "the native model has no footprint for this shape");
        plan->mode_supported = 0;
    }
}

extern "C" HRESULT devicex_texboot_plan_for2(void* device_raw, const void* desc_raw,
                                             devicex_texboot_plan* out,
                                             devicex_texboot_subresource* subs,
                                             uint32_t sub_capacity)
{
    ID3D12Device* device = (ID3D12Device*)device_raw;
    D3D12_RESOURCE_DESC desc;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT* fp;
    UINT* rows;
    UINT64* rowsz;
    UINT64 total = 0;
    UINT nsub, mips, i;
    HRESULT hr = S_OK;

    if (!device || !desc_raw || !out) return E_POINTER;
    std::memset(out, 0, sizeof(*out));
    out->struct_size = sizeof(*out);

    tb_read_desc(desc_raw, &desc);
    if (desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D &&
        desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE3D) {
        return E_INVALIDARG;
    }
    if (desc.SampleDesc.Count != 1 || desc.Width == 0 || desc.Height == 0) {
        return E_INVALIDARG;
    }
    desc.Flags = D3D12_RESOURCE_FLAG_NONE;
    desc.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;

    mips = desc.MipLevels ? desc.MipLevels : 1;
    nsub = mips * (desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D
                       ? 1u
                       : (desc.DepthOrArraySize ? desc.DepthOrArraySize : 1u));
    fp = (D3D12_PLACED_SUBRESOURCE_FOOTPRINT*)calloc(nsub, sizeof(*fp));
    rows = (UINT*)calloc(nsub, sizeof(*rows));
    rowsz = (UINT64*)calloc(nsub, sizeof(*rowsz));
    if (!fp || !rows || !rowsz) {
        hr = E_OUTOFMEMORY;
        goto done;
    }
    device->GetCopyableFootprints(&desc, 0, nsub, 0, fp, rows, rowsz, &total);
    if (!total) {
        hr = E_INVALIDARG;
        goto done;
    }
    out->format = (uint32_t)desc.Format;
    out->dimension = (uint32_t)desc.Dimension;
    out->xbox_layout = 0;
    std::memcpy(&out->xbox_layout, (const unsigned char*)desc_raw + TB_LAYOUT, 4);
    out->width = desc.Width;
    out->height = desc.Height;
    out->depth_or_array_size = desc.DepthOrArraySize;
    out->mip_levels = desc.MipLevels;
    std::memcpy(&out->ext_0x34, (const unsigned char*)desc_raw + TB_EXT34, 4);
    out->footprint_total = total;
    out->subresources = nsub;
    out->pc_layout = (uint32_t)desc.Layout;
    out->subresource_count = nsub;
    if (subs && sub_capacity >= nsub) {
        for (i = 0; i < nsub; i++) {
            subs[i].offset = fp[i].Offset;
            subs[i].row_pitch = fp[i].Footprint.RowPitch;
            subs[i].rows = rows[i];
            subs[i].row_size = rowsz[i];
        }
        out->subresource_table = subs;
    } else {
        out->subresource_table = NULL;
    }
    devicex_texboot_resolve(out);

done:
    free(fp);
    free(rows);
    free(rowsz);
    return hr;
}

extern "C" HRESULT devicex_texboot_plan_for(void* device_raw, const void* desc_raw,
                                            devicex_texboot_plan* out)
{
    return devicex_texboot_plan_for2(device_raw, desc_raw, out, NULL, 0);
}

extern "C" HRESULT devicex_texboot_create_shadow(void* device_raw, const void* desc_raw,
                                                 void** out_resource)
{
    ID3D12Device* device = (ID3D12Device*)device_raw;
    D3D12_RESOURCE_DESC desc;
    D3D12_HEAP_PROPERTIES heap;
    void* resource = nullptr;
    HRESULT hr;

    if (!device || !desc_raw || !out_resource) return E_POINTER;
    *out_resource = nullptr;

    tb_read_desc(desc_raw, &desc);
    desc.SampleDesc.Quality = 0;
    desc.Layout = D3D12_TEXTURE_LAYOUT_UNKNOWN;
    desc.Flags = D3D12_RESOURCE_FLAG_NONE;

    std::memset(&heap, 0, sizeof(heap));
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = 1;
    heap.VisibleNodeMask = 1;

    hr = device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc,
                                         D3D12_RESOURCE_STATE_COMMON, nullptr,
                                         __uuidof(ID3D12Resource), &resource);
    if (FAILED(hr) || !resource) return FAILED(hr) ? hr : E_FAIL;
    *out_resource = resource;
    return S_OK;
}

extern "C" int32_t devicex_texboot_detile(devicex_detile_fn fn, void* user,
                                          const devicex_texboot_plan* plan,
                                          const void* tiled, void* linear)
{
    if (!fn) return E_NOTIMPL;
    return fn(user, plan, tiled, linear);
}

extern "C" int32_t DEVICEX_CALL devicex_texboot_detile_default(
    void* user, const devicex_texboot_plan* plan, const void* tiled, void* linear)
{
    tb_mode mode;
    tb_format format;
    char why[128];
    (void)user;
    if (!plan) return E_POINTER;
    if (!plan->mode_supported || !plan->tiled_size) return E_NOTIMPL;
    if (!plan->subresource_table || !plan->subresource_count) return E_INVALIDARG;
    if (!tb_mode_from_layout(plan->xbox_layout, &mode) || !mode.supported)
        return E_NOTIMPL;
    if (!tb_format_from_dxgi(plan->format, &format)) return E_NOTIMPL;
    why[0] = 0;
    if (plan->dimension == (uint32_t)D3D12_RESOURCE_DIMENSION_TEXTURE3D) {
        if (tb_detile3d((uint32_t)plan->width, plan->height,
                        plan->depth_or_array_size,
                        plan->mip_levels ? plan->mip_levels : 1u,
                        &mode, &format, tiled, plan->tiled_size,
                        (const tb_upload_subresource*)plan->subresource_table,
                        plan->subresource_count, linear, plan->footprint_total, why,
                        sizeof(why)) != 0) {
            return E_INVALIDARG;
        }
        return 0;
    }
    if (tb_detile((uint32_t)plan->width, plan->height,
                  plan->mip_levels ? plan->mip_levels : 1u,
                  plan->depth_or_array_size ? plan->depth_or_array_size : 1u,
                  &mode, &format, tiled, plan->tiled_size,
                  (const tb_upload_subresource*)plan->subresource_table,
                  plan->subresource_count, linear, plan->footprint_total, why,
                  sizeof(why)) != 0) {
        return E_INVALIDARG;
    }
    return 0;
}
