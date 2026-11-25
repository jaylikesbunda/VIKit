/* gdkabi/bvh.h -- XboxBvhBuilder replacement seam.
 *
 * The shipped DLL exports 12 C++ member functions of class XboxBvhBuilder over
 * Xbox D3D12 types (ID3D12GraphicsCommandList4/6/8,
 * D3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2).
 *
 * Binary ABI reproduction is neither possible nor wanted.  A port replaces this
 * with its own builder over PC DXR:
 *
 *   ID3D12GraphicsCommandList4::GetRaytracingAccelerationStructurePrebuildInfo
 *   ID3D12GraphicsCommandList4::BuildRaytracingAccelerationStructure
 *   ID3D12GraphicsCommandList4::CopyRaytracingAccelerationStructure
 *
 * The Xbox-only pieces that must be dropped:
 *   - BVH4 compression / "rehydrate" of prebuilt structures (undocumented
 *     format; the 8.3 GB pack/core_bvh4.rpf payload cannot be consumed),
 *   - 2X batched build descriptors,
 *   - 64-bit Morton code mode.
 */
#ifndef GDKABI_BVH_H
#define GDKABI_BVH_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct gdkabi_bvh_builder gdkabi_bvh_builder;

/* device: ID3D12Device*.  enable_64bit_morton is accepted and ignored unless a
 * backend supports it. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_bvh_create(
    void* device, gdkabi_bool enable_64bit_morton, gdkabi_bvh_builder** out);
GDKABI_API void GDKABI_CALL gdkabi_bvh_destroy(gdkabi_bvh_builder* builder);

/* Portable equivalent of GetRaytracingAccelerationStructurePrebuildInfo.
 * build_inputs/out_info are the PC D3D12 structures from d3d12.h. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_bvh_get_prebuild_info(
    gdkabi_bvh_builder* builder, const void* build_inputs, void* out_info);

/* Portable equivalent of BuildRaytracingAccelerationStructure. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_bvh_build(
    gdkabi_bvh_builder* builder, void* command_list, const void* build_desc,
    uint32_t num_postbuild_info, const void* postbuild_info);

/* Portable equivalent of CopyRaytracingAccelerationStructure. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_bvh_copy(
    gdkabi_bvh_builder* builder, void* command_list, uint64_t dst,
    uint64_t src, int copy_mode);

/* ALWAYS returns E_NOTIMPL: the on-disk BVH4 format is Xbox-specific and
 * undocumented.  Rebuild from geometry instead. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_bvh_rehydrate(
    gdkabi_bvh_builder* builder, void* device_or_command_list,
    const void* build_desc, uint32_t blob_count, const uint64_t* blobs);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_BVH_H */
