/* gdkhost/d3d12_xs.h -- clean-room host replacement for the PC-compatible
 * subset of d3d12_xs.dll.
 *
 * The package imports exactly two symbols from d3d12_xs.dll:
 *
 *   D3D12SerializeVersionedRootSignature   (XboxBvhBuilder.dll)
 *   D3D12CreateRootSignatureDeserializer   (amd_fidelityfx_upscaler_xbox.dll)
 *
 * Both exist verbatim in the Windows d3d12.dll export table (observed on
 * Windows 11 26H2: ordinals 116 and 106).  This layer resolves them lazily
 * with LOAD_LIBRARY_SEARCH_SYSTEM32 and forwards the call unchanged.
 *
 * It is NOT a d3d12_xs.dll.  Xbox-only interfaces (ID3D12DeviceX,
 * D3D12XBOX_* memory/queue extensions, BVH batch descriptors) are absent by
 * design: a port must use the PC D3D12 feature set and fail honest
 * E_NOINTERFACE when it QueryInterface()s for an Xbox extension.
 */
#ifndef GDKHOST_D3D12_XS_H
#define GDKHOST_D3D12_XS_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* D3D_ROOT_SIGNATURE_VERSION values (public D3D12). */
#define GDKHOST_D3D_ROOT_SIGNATURE_VERSION_1_0 0x1
#define GDKHOST_D3D_ROOT_SIGNATURE_VERSION_1_1 0x2

/* D3D12_ROOT_SIGNATURE_FLAGS values used by ports. */
#define GDKHOST_D3D12_ROOT_SIGNATURE_FLAG_NONE                         0x00000000u
#define GDKHOST_D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT 0x00000001u
#define GDKHOST_D3D12_ROOT_SIGNATURE_FLAG_DENY_VERTEX_SHADER_ROOT_ACCESS     0x00000002u
#define GDKHOST_D3D12_ROOT_SIGNATURE_FLAG_DENY_HULL_SHADER_ROOT_ACCESS       0x00000004u
#define GDKHOST_D3D12_ROOT_SIGNATURE_FLAG_DENY_DOMAIN_SHADER_ROOT_ACCESS     0x00000008u
#define GDKHOST_D3D12_ROOT_SIGNATURE_FLAG_DENY_GEOMETRY_SHADER_ROOT_ACCESS   0x00000010u
#define GDKHOST_D3D12_ROOT_SIGNATURE_FLAG_DENY_PIXEL_SHADER_ROOT_ACCESS      0x00000020u

/* Layout-compatible with the public D3D12_ROOT_SIGNATURE_DESC.  The pointer
 * fields are typed as const void* because gdk-host does not redefine the
 * D3D12 parameter/sampler structs; include d3d12.h in port code and cast, or
 * use the fields directly for an empty signature.  Sizes: 20 bytes on x86,
 * 40 bytes on x64. */
typedef struct gdkhost_d3d12_root_signature_desc {
    uint32_t    num_parameters;
    const void* parameters;
    uint32_t    num_static_samplers;
    const void* static_samplers;
    uint32_t    flags;
} gdkhost_d3d12_root_signature_desc;

/* Layout-compatible with D3D12_VERSIONED_ROOT_SIGNATURE_DESC.  Desc_1_0 and
 * Desc_1_1 have the same size; only the pointed-to parameter types differ. */
typedef struct gdkhost_d3d12_versioned_root_signature_desc {
    int32_t version;                 /* GDKHOST_D3D_ROOT_SIGNATURE_VERSION_* */
    union {
        gdkhost_d3d12_root_signature_desc desc_1_0;
        gdkhost_d3d12_root_signature_desc desc_1_1;
    } desc;
} gdkhost_d3d12_versioned_root_signature_desc;

/* IID_ID3D12RootSignatureDeserializer =
 * {34AB647B-3CC8-46AC-841B-C0965645C046} (public d3d12.h). */
GDKHOST_API extern const gdkhost_guid gdkhost_iid_ID3D12RootSignatureDeserializer;

/* Host module / export probe.  All fields are 1 when present. */
typedef struct gdkhost_d3d12_info {
    uint32_t struct_size;
    uint32_t version;
    uint32_t module_loaded;
    uint32_t serialize_versioned_root_signature;
    uint32_t create_root_signature_deserializer;
    uint32_t create_versioned_root_signature_deserializer;
    uint32_t serialize_root_signature;
    uint32_t create_device;
    uint32_t get_debug_interface;
    uint32_t get_interface;
} gdkhost_d3d12_info;

#define GDKHOST_D3D12_INFO_VERSION 1u

/* 1 when d3d12.dll loaded and at least the two hosted entry points resolve. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_d3d12_available(void);

/* Fill *info with the export probe result.  Returns S_OK, E_POINTER, or
 * E_INVALIDARG for a mismatched struct_size/version. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_get_info(
    gdkhost_d3d12_info* info);

/* --- exact forwards ---------------------------------------------------- */
/* Return the host HRESULT unchanged.  If d3d12.dll or the entry point is
 * unavailable the result is GDKHOST_E_HOST_MISSING / GDKHOST_E_PROC_MISSING,
 * never a fake success.  *blob and *error_blob are set to NULL before the
 * forward when the caller supplied non-NULL pointers. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_d3d12_serialize_versioned_root_signature(
    const gdkhost_d3d12_versioned_root_signature_desc* desc,
    void** blob, void** error_blob);

GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_d3d12_create_root_signature_deserializer(
    const void* data, gdkhost_size size,
    const gdkhost_guid* riid, void** out);

/* D3D12GetDebugInterface(REFIID riid, void** ppvDebug) -> HRESULT.
 * SOURCED: d3d12.h PFN_D3D12_GET_DEBUG_INTERFACE.  Forwarded verbatim to
 * System32 d3d12.dll; a missing module/export is E_HOST_MISSING /
 * E_PROC_MISSING, never a fake success.  *out is NULLed before the forward. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_d3d12_get_debug_interface(const gdkhost_guid* riid, void** out);

/* --- COM helpers (no d3d12.h needed) ----------------------------------- */
/* ID3DBlob vtable: 0 QueryInterface, 1 AddRef, 2 Release,
 *                  3 GetBufferPointer, 4 GetBufferSize. */
GDKHOST_API const void* GDKHOST_CALL gdkhost_d3d12_blob_data(void* blob);
GDKHOST_API gdkhost_size GDKHOST_CALL gdkhost_d3d12_blob_size(void* blob);

/* ID3D12RootSignatureDeserializer vtable: 0..2 IUnknown, 3
 * GetRootSignatureDesc.  Reads the first three fields of the returned
 * D3D12_ROOT_SIGNATURE_DESC, which is enough for a round-trip assertion. */
typedef struct gdkhost_d3d12_root_signature_view {
    uint32_t num_parameters;
    uint32_t num_static_samplers;
    uint32_t flags;
    uint32_t reserved;
} gdkhost_d3d12_root_signature_view;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_deserializer_get_desc(
    void* deserializer, gdkhost_d3d12_root_signature_view* out);

/* Generic IUnknown::Release (slot 2); NULL-safe. */
GDKHOST_API void GDKHOST_CALL gdkhost_d3d12_release(void* com_object);

/* --- optional GDK-compatible names ------------------------------------- */
#if defined(GDKHOST_ENABLE_GDK_NAMES) && GDKHOST_ENABLE_GDK_NAMES
long GDKHOST_CALL D3D12SerializeVersionedRootSignature(
    const gdkhost_d3d12_versioned_root_signature_desc* desc,
    void** blob, void** error_blob);
long GDKHOST_CALL D3D12CreateRootSignatureDeserializer(
    const void* data, gdkhost_size size,
    const gdkhost_guid* riid, void** out);
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_D3D12_XS_H */
