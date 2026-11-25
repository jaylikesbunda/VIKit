/* bvh_stub.c -- portable BVH builder seam over PC DXR.
 *
 * No GPU work is performed in this tier.  The point of the module is to give a
 * port a stable place to plug in DXR, and to make the two Xbox-only operations
 * (rehydrate / BVH4) fail explicitly instead of silently producing garbage.
 */
#include "gdkabi_internal.h"

struct gdkabi_bvh_builder {
    void* device;
    int   morton64;
};

gdkabi_hresult GDKABI_CALL gdkabi_bvh_create(void* device,
                                             gdkabi_bool enable_64bit_morton,
                                             gdkabi_bvh_builder** out)
{
    gdkabi_bvh_builder* b;
    if (!out) return GDKABI_E_POINTER;
    b = (gdkabi_bvh_builder*)calloc(1, sizeof *b);
    if (!b) return GDKABI_E_OUTOFMEMORY;
    b->device = device;
    b->morton64 = enable_64bit_morton ? 1 : 0;
    *out = b;
    return GDKABI_S_OK;
}

void GDKABI_CALL gdkabi_bvh_destroy(gdkabi_bvh_builder* builder)
{
    free(builder);
}

gdkabi_hresult GDKABI_CALL gdkabi_bvh_get_prebuild_info(
    gdkabi_bvh_builder* builder, const void* build_inputs, void* out_info)
{
    (void)build_inputs; (void)out_info;
    if (!builder) return GDKABI_E_POINTER;
    GDKABI_NOT_IMPLEMENTED("BVH prebuild info (needs a DXR backend)");
    return GDKABI_E_NOTIMPL;
}

gdkabi_hresult GDKABI_CALL gdkabi_bvh_build(
    gdkabi_bvh_builder* builder, void* command_list, const void* build_desc,
    uint32_t num_postbuild_info, const void* postbuild_info)
{
    (void)command_list; (void)build_desc; (void)num_postbuild_info;
    (void)postbuild_info;
    if (!builder) return GDKABI_E_POINTER;
    GDKABI_NOT_IMPLEMENTED("BVH build (needs a DXR backend)");
    return GDKABI_E_NOTIMPL;
}

gdkabi_hresult GDKABI_CALL gdkabi_bvh_copy(
    gdkabi_bvh_builder* builder, void* command_list, uint64_t dst,
    uint64_t src, int copy_mode)
{
    (void)command_list; (void)dst; (void)src; (void)copy_mode;
    if (!builder) return GDKABI_E_POINTER;
    GDKABI_NOT_IMPLEMENTED("BVH copy (needs a DXR backend)");
    return GDKABI_E_NOTIMPL;
}

gdkabi_hresult GDKABI_CALL gdkabi_bvh_rehydrate(
    gdkabi_bvh_builder* builder, void* device_or_command_list,
    const void* build_desc, uint32_t blob_count, const uint64_t* blobs)
{
    (void)builder; (void)device_or_command_list; (void)build_desc;
    (void)blob_count; (void)blobs;
    /* Not a tier problem: the BVH4 on-disk format is Xbox-specific and
     * undocumented.  Rebuild from geometry on PC. */
    gdkabi_log(1, "BVH4 rehydrate is unsupported by design (Xbox-only format)");
    return GDKABI_E_NOTIMPL;
}
