/* d3d12_xs_stub.c -- forwards the PC-compatible subset of d3d12_xs.dll to
 * d3d12.dll.  Xbox-only device interfaces are intentionally absent.
 *
 * With GDKABI_ENABLE_HOST_BACKENDS=0 nothing is loaded and every call returns
 * E_NOTIMPL, so unit tests never create a GPU device.
 */
#include "gdkabi_internal.h"

static void* g_d3d12 = NULL;
static int   g_d3d12_tried = 0;

static void* d3d12_module(void)
{
    if (!g_d3d12 && !g_d3d12_tried) {
        g_d3d12_tried = 1;
        g_d3d12 = gdkabi_host_load("d3d12.dll");
        if (g_d3d12) gdkabi_log(2, "d3d12.dll resolved for forwarding");
        else gdkabi_log(1, "d3d12.dll not available");
    }
    return g_d3d12;
}

gdkabi_bool GDKABI_CALL gdkabi_d3d12_available(void)
{
    return d3d12_module() ? 1 : 0;
}

#if GDKABI_ENABLE_HOST_BACKENDS

typedef long (GDKABI_CALL *fn_serialize_versioned)(const void*, void**, void**);
typedef long (GDKABI_CALL *fn_create_deserializer)(const void*, size_t,
                                                   const void*, void**);
typedef long (GDKABI_CALL *fn_create_device)(void*, int, const void*, void**);
typedef long (GDKABI_CALL *fn_get_debug)(const void*, void**);
typedef long (GDKABI_CALL *fn_serialize_rs)(const void*, int, void**, void**);
typedef long (GDKABI_CALL *fn_get_interface)(const void*, const void*, void**);

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_serialize_versioned_root_signature(
    const gdkabi_D3D12_VERSIONED_ROOT_SIGNATURE_DESC* desc,
    gdkabi_ID3DBlob** blob, gdkabi_ID3DBlob** error_blob)
{
    void* m = d3d12_module();
    fn_serialize_versioned fn = m ? (fn_serialize_versioned)
        gdkabi_host_symbol(m, "D3D12SerializeVersionedRootSignature") : NULL;
    if (!fn) return GDKABI_E_NOTIMPL;
    return (gdkabi_hresult)fn(desc, (void**)blob, (void**)error_blob);
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_create_root_signature_deserializer(
    const void* data, gdkabi_size size, const gdkabi_guid* riid, void** out)
{
    void* m = d3d12_module();
    fn_create_deserializer fn = m ? (fn_create_deserializer)
        gdkabi_host_symbol(m, "D3D12CreateRootSignatureDeserializer") : NULL;
    if (!fn) return GDKABI_E_NOTIMPL;
    return (gdkabi_hresult)fn(data, size, riid, out);
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_create_device(
    void* adapter, int minimum_feature_level, const gdkabi_guid* riid, void** out)
{
    void* m = d3d12_module();
    fn_create_device fn = m ? (fn_create_device)
        gdkabi_host_symbol(m, "D3D12CreateDevice") : NULL;
    if (!fn) return GDKABI_E_NOTIMPL;
    return (gdkabi_hresult)fn(adapter, minimum_feature_level, riid, out);
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_get_debug_interface(
    const gdkabi_guid* riid, void** out)
{
    void* m = d3d12_module();
    fn_get_debug fn = m ? (fn_get_debug)
        gdkabi_host_symbol(m, "D3D12GetDebugInterface") : NULL;
    if (!fn) return GDKABI_E_NOTIMPL;
    return (gdkabi_hresult)fn(riid, out);
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_serialize_root_signature(
    const gdkabi_D3D12_ROOT_SIGNATURE_DESC* desc, int version,
    gdkabi_ID3DBlob** blob, gdkabi_ID3DBlob** error_blob)
{
    void* m = d3d12_module();
    fn_serialize_rs fn = m ? (fn_serialize_rs)
        gdkabi_host_symbol(m, "D3D12SerializeRootSignature") : NULL;
    if (!fn) return GDKABI_E_NOTIMPL;
    return (gdkabi_hresult)fn(desc, version, (void**)blob, (void**)error_blob);
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_get_interface(
    const gdkabi_guid* clsid, const gdkabi_guid* riid, void** out)
{
    void* m = d3d12_module();
    fn_get_interface fn = m ? (fn_get_interface)
        gdkabi_host_symbol(m, "D3D12GetInterface") : NULL;
    if (!fn) return GDKABI_E_NOTIMPL;
    return (gdkabi_hresult)fn(clsid, riid, out);
}

#else /* !GDKABI_ENABLE_HOST_BACKENDS */

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_serialize_versioned_root_signature(
    const gdkabi_D3D12_VERSIONED_ROOT_SIGNATURE_DESC* desc,
    gdkabi_ID3DBlob** blob, gdkabi_ID3DBlob** error_blob)
{
    (void)desc; (void)blob; (void)error_blob;
    GDKABI_NOT_IMPLEMENTED("D3D12SerializeVersionedRootSignature "
                           "(build with GDKABI_ENABLE_HOST_BACKENDS=1)");
    return GDKABI_E_NOTIMPL;
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_create_root_signature_deserializer(
    const void* data, gdkabi_size size, const gdkabi_guid* riid, void** out)
{
    (void)data; (void)size; (void)riid; (void)out;
    GDKABI_NOT_IMPLEMENTED("D3D12CreateRootSignatureDeserializer");
    return GDKABI_E_NOTIMPL;
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_create_device(
    void* adapter, int minimum_feature_level, const gdkabi_guid* riid, void** out)
{
    (void)adapter; (void)minimum_feature_level; (void)riid; (void)out;
    GDKABI_NOT_IMPLEMENTED("D3D12CreateDevice");
    return GDKABI_E_NOTIMPL;
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_get_debug_interface(
    const gdkabi_guid* riid, void** out)
{
    (void)riid; (void)out;
    return GDKABI_E_NOTIMPL;
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_serialize_root_signature(
    const gdkabi_D3D12_ROOT_SIGNATURE_DESC* desc, int version,
    gdkabi_ID3DBlob** blob, gdkabi_ID3DBlob** error_blob)
{
    (void)desc; (void)version; (void)blob; (void)error_blob;
    return GDKABI_E_NOTIMPL;
}

gdkabi_hresult GDKABI_CALL gdkabi_d3d12_get_interface(
    const gdkabi_guid* clsid, const gdkabi_guid* riid, void** out)
{
    (void)clsid; (void)riid; (void)out;
    return GDKABI_E_NOTIMPL;
}

#endif /* GDKABI_ENABLE_HOST_BACKENDS */

void GDKABI_CALL gdkabi_d3d12_release(void* com_object)
{
    gdkabi_com_release(com_object);
}
