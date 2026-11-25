/* gdkabi/d3d12_xs.h -- d3d12_xs.dll (Direct3D 12 Xbox) replacement surface.
 *
 * Observed imports from this module in the package are only two serialization
 * helpers, and both exist verbatim in the PC d3d12.dll:
 *
 *   D3D12SerializeVersionedRootSignature      (XboxBvhBuilder.dll)
 *   D3D12CreateRootSignatureDeserializer      (amd_fidelityfx_upscaler_xbox.dll)
 *
 * The rest of D3D12.X (ID3D12DeviceX, D3D12XBOX_* memory/queue extensions,
 * Xbox BVH batch descriptors) has no PC equivalent.  Those are deliberately
 * NOT declared here: a port must use the PC D3D12 feature set.
 *
 * All calls forward to d3d12.dll through GetProcAddress when
 * GDKABI_ENABLE_HOST_BACKENDS=1; otherwise they return E_NOTIMPL without
 * touching a GPU.
 */
#ifndef GDKABI_D3D12_XS_H
#define GDKABI_D3D12_XS_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Opaque handles; the real types are COM interfaces from d3d12.h. */
typedef struct gdkabi_ID3D12Device        gdkabi_ID3D12Device;
typedef struct gdkabi_ID3D12CommandList   gdkabi_ID3D12CommandList;
typedef struct gdkabi_ID3DBlob            gdkabi_ID3DBlob;
typedef struct gdkabi_ID3D12RootSignatureDeserializer
                                          gdkabi_ID3D12RootSignatureDeserializer;
typedef struct gdkabi_D3D12_VERSIONED_ROOT_SIGNATURE_DESC
                                          gdkabi_D3D12_VERSIONED_ROOT_SIGNATURE_DESC;
typedef struct gdkabi_D3D12_ROOT_SIGNATURE_DESC
                                          gdkabi_D3D12_ROOT_SIGNATURE_DESC;

/* D3D_FEATURE_LEVEL is an int-typed enum.  Values used by ports: */
#define GDKABI_D3D_FEATURE_LEVEL_11_0 0xb000
#define GDKABI_D3D_FEATURE_LEVEL_12_0 0xc000
#define GDKABI_D3D_FEATURE_LEVEL_12_1 0xc100
#define GDKABI_D3D_FEATURE_LEVEL_12_2 0xc200

/* Root-signature serialization version (D3D_ROOT_SIGNATURE_VERSION). */
#define GDKABI_D3D_ROOT_SIGNATURE_VERSION_1_0 0x1
#define GDKABI_D3D_ROOT_SIGNATURE_VERSION_1_1 0x2

/* 1 when the host d3d12.dll was found and the requested entry point resolved. */
GDKABI_API gdkabi_bool GDKABI_CALL gdkabi_d3d12_available(void);

/* --- observed imports -------------------------------------------------- */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_d3d12_serialize_versioned_root_signature(
    const gdkabi_D3D12_VERSIONED_ROOT_SIGNATURE_DESC* desc,
    gdkabi_ID3DBlob** blob, gdkabi_ID3DBlob** error_blob);

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_d3d12_create_root_signature_deserializer(
    const void* data, gdkabi_size size, const gdkabi_guid* riid, void** out);

/* --- expected title imports (inferred; EXE absent) --------------------- */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_d3d12_create_device(
    void* adapter, int minimum_feature_level, const gdkabi_guid* riid, void** out);

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_d3d12_get_debug_interface(
    const gdkabi_guid* riid, void** out);

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_d3d12_serialize_root_signature(
    const gdkabi_D3D12_ROOT_SIGNATURE_DESC* desc, int version,
    gdkabi_ID3DBlob** blob, gdkabi_ID3DBlob** error_blob);

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_d3d12_get_interface(
    const gdkabi_guid* clsid, const gdkabi_guid* riid, void** out);

/* Release an ID3DBlob returned above (calls the object's Release vtable slot).
 * Provided so callers do not need d3d12.h. */
GDKABI_API void GDKABI_CALL gdkabi_d3d12_release(void* com_object);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_D3D12_XS_H */
