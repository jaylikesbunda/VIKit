/* devicex_dxgi.h -- DXGI device/adapter/output facade for devicex-proxy.
 *
 * Adapted for devicex-proxy from <testbed>/psychonauts2/dxgi-prep
 * (dxgi_from_d3d12.h / dxgi_from_d3d12.c).  That module is a clean-room,
 * opt-in, fail-closed adapter-discovery seam for the Psychonauts 2
 * IDXGIDevice1 query.  Provenance: psychonauts2 dxgi-prep, NOT target title evidence.
 *
 * This is a MODIFIED copy: devicex_ prefix; the native adapter is wrapped so
 * GetDesc / EnumOutputs / GetParent(IDXGIFactory1) enumerate through the same
 * facade, and unsupported outputs fail closed.  Modifications are marked
 * "devicex-proxy change".
 *
 * Model: QueryInterface(IDXGIDevice1 / IDXGIDevice / IDXGIObject) on the device
 * proxy returns a facade over the genuine Windows adapter selected by the PC
 * D3D12 device LUID.  Neither the adapter nor its factory is the native object
 * the title sees; both are facades that delegate to the native object.  No
 * fallback adapter is invented.
 */
#ifndef DEVICEX_DXGI_H
#define DEVICEX_DXGI_H

#include <stdint.h>
#include <windows.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Create the IDXGIDevice1 facade for `real_device`.  `outer` is the device
 * proxy: the facade delegates IID_IUnknown to it for identity, and AddRefs it.
 * On success *out owns one reference.  Returns E_POINTER for a missing
 * argument, or the DXGI error when the adapter cannot be resolved. */
HRESULT devicex_dxgi_device1_create(void* real_device, void* outer, void** out);

/* 1 when `iid` is one of the DXGI device IIDs the facade answers. */
int devicex_dxgi_is_device_iid(const GUID* iid);

/* Maximum number of outputs EnumOutputs will return.  The console has one; an
 * index at or above this returns DXGI_ERROR_NOT_FOUND, and an output whose
 * interface level is not supported returns E_NOINTERFACE (fail closed). */
void devicex_dxgi_set_max_outputs(uint32_t max_outputs);
uint32_t devicex_dxgi_get_max_outputs(void);

typedef struct devicex_dxgi_stats {
    uint32_t device_facades;
    uint32_t adapter_facades;
    uint32_t factory_facades;
    uint32_t output_facades;
    uint32_t enum_outputs_calls;
    uint32_t outputs_refused;      /* unsupported output interface / shape */
    uint32_t adapters_refused;     /* unsupported adapter interface */
} devicex_dxgi_stats;

void devicex_dxgi_get_stats(devicex_dxgi_stats* out);
void devicex_dxgi_reset_stats(void);

/* Opt-in offscreen capture / debugging helpers implemented in devicex_dxgi.cpp.
 * Declared here (inside the extern "C" block) so a C++ build of the proxy
 * resolves the C-linkage definitions; without this the acceptance binary gets
 * mangled undefined references. */
HRESULT devicex_capture_offscreen(void* device, void* list, void* texture,
                                  UINT width, UINT height, UINT state,
                                  void** out, UINT* row_pitch);
UINT64 devicex_count_offscreen(void* buffer, UINT width, UINT height, UINT pitch);
void devicex_capture_info_queue(void* device, const char* path);
void devicex_capture_info_queue_force(void* device, const char* path);
void devicex_capture_dred(void* device, const char* path);

#ifdef __cplusplus
}
#endif

#endif /* DEVICEX_DXGI_H */
