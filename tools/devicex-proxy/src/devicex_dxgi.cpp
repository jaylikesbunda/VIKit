/*
 * devicex_dxgi.cpp -- DXGI device/adapter/output facade for devicex-proxy.
 *
 * Adapted from <testbed>/psychonauts2/dxgi-prep/dxgi_from_d3d12.c (a
 * clean-room, opt-in, fail-closed adapter-discovery seam).  Provenance:
 * psychonauts2 dxgi-prep, NOT target title evidence.
 *
 * MODIFIED for devicex-proxy:
 *   - the native adapter is wrapped by an IDXGIAdapter1 facade, so GetDesc,
 *     EnumOutputs and GetParent(IDXGIFactory1) all enumerate through the facade;
 *   - the factory is wrapped by an IDXGIFactory1 facade (EnumAdapters /
 *     EnumAdapters1 return adapter facades);
 *   - outputs are wrapped by an IDXGIOutput facade; an output whose interface
 *     level is not supported, or an index past the configured maximum, fails
 *     closed (E_NOINTERFACE / DXGI_ERROR_NOT_FOUND);
 *   - vtables are initialised once at runtime instead of with C designated
 *     initialisers.
 *
 * Build: g++ -std=c++17 -O2 -c devicex_dxgi.cpp
 */
#define _WIN32_WINNT 0x0A00
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <d3d12sdklayers.h>

#include <cstdio>
#include <cstring>

#include "devicex/devicex_dxgi.h"

namespace {

/* Manual vtables: the COM object's first 8 bytes are a vtable pointer, and the
 * method order matches the public interface exactly.  MinGW's dxgi.h only
 * defines the *Vtbl structs in C mode, so they are declared here. */
typedef struct DxgiDeviceVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(IDXGIDevice1*, REFIID, void**);
    ULONG (STDMETHODCALLTYPE *AddRef)(IDXGIDevice1*);
    ULONG (STDMETHODCALLTYPE *Release)(IDXGIDevice1*);
    HRESULT (STDMETHODCALLTYPE *SetPrivateData)(IDXGIDevice1*, REFGUID, UINT, const void*);
    HRESULT (STDMETHODCALLTYPE *SetPrivateDataInterface)(IDXGIDevice1*, REFGUID, const IUnknown*);
    HRESULT (STDMETHODCALLTYPE *GetPrivateData)(IDXGIDevice1*, REFGUID, UINT*, void*);
    HRESULT (STDMETHODCALLTYPE *GetParent)(IDXGIDevice1*, REFIID, void**);
    HRESULT (STDMETHODCALLTYPE *GetAdapter)(IDXGIDevice1*, IDXGIAdapter**);
    HRESULT (STDMETHODCALLTYPE *CreateSurface)(IDXGIDevice1*, const DXGI_SURFACE_DESC*, UINT,
                                               DXGI_USAGE, const DXGI_SHARED_RESOURCE*,
                                               IDXGISurface**);
    HRESULT (STDMETHODCALLTYPE *QueryResourceResidency)(IDXGIDevice1*, IUnknown* const*,
                                                        DXGI_RESIDENCY*, UINT);
    HRESULT (STDMETHODCALLTYPE *SetGPUThreadPriority)(IDXGIDevice1*, INT);
    HRESULT (STDMETHODCALLTYPE *GetGPUThreadPriority)(IDXGIDevice1*, INT*);
    HRESULT (STDMETHODCALLTYPE *SetMaximumFrameLatency)(IDXGIDevice1*, UINT);
    HRESULT (STDMETHODCALLTYPE *GetMaximumFrameLatency)(IDXGIDevice1*, UINT*);
} DxgiDeviceVtbl;

typedef struct DxgiAdapterVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(IDXGIAdapter1*, REFIID, void**);
    ULONG (STDMETHODCALLTYPE *AddRef)(IDXGIAdapter1*);
    ULONG (STDMETHODCALLTYPE *Release)(IDXGIAdapter1*);
    HRESULT (STDMETHODCALLTYPE *SetPrivateData)(IDXGIAdapter1*, REFGUID, UINT, const void*);
    HRESULT (STDMETHODCALLTYPE *SetPrivateDataInterface)(IDXGIAdapter1*, REFGUID, const IUnknown*);
    HRESULT (STDMETHODCALLTYPE *GetPrivateData)(IDXGIAdapter1*, REFGUID, UINT*, void*);
    HRESULT (STDMETHODCALLTYPE *GetParent)(IDXGIAdapter1*, REFIID, void**);
    HRESULT (STDMETHODCALLTYPE *EnumOutputs)(IDXGIAdapter1*, UINT, IDXGIOutput**);
    HRESULT (STDMETHODCALLTYPE *GetDesc)(IDXGIAdapter1*, DXGI_ADAPTER_DESC*);
    HRESULT (STDMETHODCALLTYPE *CheckInterfaceSupport)(IDXGIAdapter1*, REFGUID, LARGE_INTEGER*);
    HRESULT (STDMETHODCALLTYPE *GetDesc1)(IDXGIAdapter1*, DXGI_ADAPTER_DESC1*);
} DxgiAdapterVtbl;

typedef struct DxgiFactoryVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(IDXGIFactory1*, REFIID, void**);
    ULONG (STDMETHODCALLTYPE *AddRef)(IDXGIFactory1*);
    ULONG (STDMETHODCALLTYPE *Release)(IDXGIFactory1*);
    HRESULT (STDMETHODCALLTYPE *SetPrivateData)(IDXGIFactory1*, REFGUID, UINT, const void*);
    HRESULT (STDMETHODCALLTYPE *SetPrivateDataInterface)(IDXGIFactory1*, REFGUID, const IUnknown*);
    HRESULT (STDMETHODCALLTYPE *GetPrivateData)(IDXGIFactory1*, REFGUID, UINT*, void*);
    HRESULT (STDMETHODCALLTYPE *GetParent)(IDXGIFactory1*, REFIID, void**);
    HRESULT (STDMETHODCALLTYPE *EnumAdapters)(IDXGIFactory1*, UINT, IDXGIAdapter**);
    HRESULT (STDMETHODCALLTYPE *MakeWindowAssociation)(IDXGIFactory1*, HWND, UINT);
    HRESULT (STDMETHODCALLTYPE *GetWindowAssociation)(IDXGIFactory1*, HWND*);
    HRESULT (STDMETHODCALLTYPE *CreateSwapChain)(IDXGIFactory1*, IUnknown*, HWND,
                                                 const DXGI_SWAP_CHAIN_DESC*, IDXGISwapChain**);
    HRESULT (STDMETHODCALLTYPE *CreateSoftwareAdapter)(IDXGIFactory1*, HMODULE, IDXGIAdapter**);
    HRESULT (STDMETHODCALLTYPE *EnumAdapters1)(IDXGIFactory1*, UINT, IDXGIAdapter1**);
    HRESULT (STDMETHODCALLTYPE *IsCurrent)(IDXGIFactory1*);
} DxgiFactoryVtbl;

typedef struct DxgiOutputVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(IDXGIOutput*, REFIID, void**);
    ULONG (STDMETHODCALLTYPE *AddRef)(IDXGIOutput*);
    ULONG (STDMETHODCALLTYPE *Release)(IDXGIOutput*);
    HRESULT (STDMETHODCALLTYPE *SetPrivateData)(IDXGIOutput*, REFGUID, UINT, const void*);
    HRESULT (STDMETHODCALLTYPE *SetPrivateDataInterface)(IDXGIOutput*, REFGUID, const IUnknown*);
    HRESULT (STDMETHODCALLTYPE *GetPrivateData)(IDXGIOutput*, REFGUID, UINT*, void*);
    HRESULT (STDMETHODCALLTYPE *GetParent)(IDXGIOutput*, REFIID, void**);
    HRESULT (STDMETHODCALLTYPE *GetDesc)(IDXGIOutput*, DXGI_OUTPUT_DESC*);
    HRESULT (STDMETHODCALLTYPE *GetDisplayModeList)(IDXGIOutput*, DXGI_FORMAT, UINT,
                                                    DXGI_MODE_DESC*, UINT*);
    HRESULT (STDMETHODCALLTYPE *FindClosestMatchingMode)(IDXGIOutput*, const DXGI_MODE_DESC*,
                                                         DXGI_MODE_DESC*, IUnknown*);
    HRESULT (STDMETHODCALLTYPE *TakeOwnership)(IDXGIOutput*, IUnknown*, BOOL);
    void (STDMETHODCALLTYPE *ReleaseOwnership)(IDXGIOutput*);
    HRESULT (STDMETHODCALLTYPE *SetDisplaySurface)(IDXGIOutput*, IDXGISurface*);
    HRESULT (STDMETHODCALLTYPE *GetDisplaySurfaceData)(IDXGIOutput*, IDXGISurface*);
    HRESULT (STDMETHODCALLTYPE *GetFrameStatistics)(IDXGIOutput*, DXGI_FRAME_STATISTICS*);
    HRESULT (STDMETHODCALLTYPE *WaitForVBlank)(IDXGIOutput*);
    HRESULT (STDMETHODCALLTYPE *GetGammaControlCapabilities)(IDXGIOutput*,
                                                             DXGI_GAMMA_CONTROL_CAPABILITIES*);
    HRESULT (STDMETHODCALLTYPE *SetGammaControl)(IDXGIOutput*, const DXGI_GAMMA_CONTROL*);
    HRESULT (STDMETHODCALLTYPE *GetGammaControl)(IDXGIOutput*, DXGI_GAMMA_CONTROL*);
} DxgiOutputVtbl;

volatile LONG g_device_facades = 0;
volatile LONG g_adapter_facades = 0;
volatile LONG g_factory_facades = 0;
volatile LONG g_output_facades = 0;
volatile LONG g_enum_outputs_calls = 0;
volatile LONG g_outputs_refused = 0;
volatile LONG g_adapters_refused = 0;
uint32_t g_max_outputs = 1;
SRWLOCK g_vtbl_lock = SRWLOCK_INIT;
int g_vtbl_ready = 0;

struct DxgiDevice {
    DxgiDeviceVtbl* lpVtbl;  /* first member: the COM vtable pointer */
    volatile LONG refs;
    IDXGIDevice1* real;      /* native DXGI device (may be NULL) */
    IDXGIAdapter1* adapter;  /* native adapter resolved by LUID */
    IUnknown* outer;         /* device proxy */
};

struct DxgiAdapter {
    DxgiAdapterVtbl* lpVtbl;
    volatile LONG refs;
    IDXGIAdapter1* real;     /* native adapter */
    IUnknown* outer;
};

struct DxgiFactory {
    DxgiFactoryVtbl* lpVtbl;
    volatile LONG refs;
    IDXGIFactory1* real;     /* native factory */
    IUnknown* outer;
};

struct DxgiOutput {
    DxgiOutputVtbl* lpVtbl;
    volatile LONG refs;
    IDXGIOutput* real;       /* native output */
    IUnknown* outer;
};

static DxgiDeviceVtbl g_dev_vtbl;
static DxgiAdapterVtbl g_adapter_vtbl;
static DxgiFactoryVtbl g_factory_vtbl;
static DxgiOutputVtbl g_output_vtbl;

/* ---- forward declarations ------------------------------------------------ */
HRESULT STDMETHODCALLTYPE dev_qi(IDXGIDevice1*, REFIID, void**);
ULONG STDMETHODCALLTYPE dev_addref(IDXGIDevice1*);
ULONG STDMETHODCALLTYPE dev_release(IDXGIDevice1*);
HRESULT STDMETHODCALLTYPE dev_get_adapter(IDXGIDevice1*, IDXGIAdapter**);
HRESULT STDMETHODCALLTYPE dev_get_parent(IDXGIDevice1*, REFIID, void**);
HRESULT STDMETHODCALLTYPE dev_set_max_latency(IDXGIDevice1*, UINT);
HRESULT STDMETHODCALLTYPE dev_get_max_latency(IDXGIDevice1*, UINT*);

HRESULT STDMETHODCALLTYPE ad_qi(IDXGIAdapter1*, REFIID, void**);
ULONG STDMETHODCALLTYPE ad_addref(IDXGIAdapter1*);
ULONG STDMETHODCALLTYPE ad_release(IDXGIAdapter1*);
HRESULT STDMETHODCALLTYPE ad_set_private(IDXGIAdapter1*, REFGUID, UINT, const void*);
HRESULT STDMETHODCALLTYPE ad_set_private_iface(IDXGIAdapter1*, REFGUID, const IUnknown*);
HRESULT STDMETHODCALLTYPE ad_get_private(IDXGIAdapter1*, REFGUID, UINT*, void*);
HRESULT STDMETHODCALLTYPE ad_get_parent(IDXGIAdapter1*, REFIID, void**);
HRESULT STDMETHODCALLTYPE ad_enum_outputs(IDXGIAdapter1*, UINT, IDXGIOutput**);
HRESULT STDMETHODCALLTYPE ad_get_desc(IDXGIAdapter1*, DXGI_ADAPTER_DESC*);
HRESULT STDMETHODCALLTYPE ad_check_iface(IDXGIAdapter1*, REFGUID, LARGE_INTEGER*);
HRESULT STDMETHODCALLTYPE ad_get_desc1(IDXGIAdapter1*, DXGI_ADAPTER_DESC1*);

HRESULT STDMETHODCALLTYPE fa_qi(IDXGIFactory1*, REFIID, void**);
ULONG STDMETHODCALLTYPE fa_addref(IDXGIFactory1*);
ULONG STDMETHODCALLTYPE fa_release(IDXGIFactory1*);
HRESULT STDMETHODCALLTYPE fa_set_private(IDXGIFactory1*, REFGUID, UINT, const void*);
HRESULT STDMETHODCALLTYPE fa_set_private_iface(IDXGIFactory1*, REFGUID, const IUnknown*);
HRESULT STDMETHODCALLTYPE fa_get_private(IDXGIFactory1*, REFGUID, UINT*, void*);
HRESULT STDMETHODCALLTYPE fa_get_parent(IDXGIFactory1*, REFIID, void**);
HRESULT STDMETHODCALLTYPE fa_enum_adapters(IDXGIFactory1*, UINT, IDXGIAdapter**);
HRESULT STDMETHODCALLTYPE fa_make_window_assoc(IDXGIFactory1*, HWND, UINT);
HRESULT STDMETHODCALLTYPE fa_get_window_assoc(IDXGIFactory1*, HWND*);
HRESULT STDMETHODCALLTYPE fa_create_swapchain(IDXGIFactory1*, IUnknown*, HWND,
                                              const DXGI_SWAP_CHAIN_DESC*, IDXGISwapChain**);
HRESULT STDMETHODCALLTYPE fa_create_software_adapter(IDXGIFactory1*, HMODULE, IDXGIAdapter**);
HRESULT STDMETHODCALLTYPE fa_enum_adapters1(IDXGIFactory1*, UINT, IDXGIAdapter1**);
HRESULT STDMETHODCALLTYPE fa_is_current(IDXGIFactory1*);

HRESULT STDMETHODCALLTYPE ou_qi(IDXGIOutput*, REFIID, void**);
ULONG STDMETHODCALLTYPE ou_addref(IDXGIOutput*);
ULONG STDMETHODCALLTYPE ou_release(IDXGIOutput*);
HRESULT STDMETHODCALLTYPE ou_set_private(IDXGIOutput*, REFGUID, UINT, const void*);
HRESULT STDMETHODCALLTYPE ou_set_private_iface(IDXGIOutput*, REFGUID, const IUnknown*);
HRESULT STDMETHODCALLTYPE ou_get_private(IDXGIOutput*, REFGUID, UINT*, void*);
HRESULT STDMETHODCALLTYPE ou_get_parent(IDXGIOutput*, REFIID, void**);
HRESULT STDMETHODCALLTYPE ou_get_desc(IDXGIOutput*, DXGI_OUTPUT_DESC*);
HRESULT STDMETHODCALLTYPE ou_get_display_mode_list(IDXGIOutput*, DXGI_FORMAT, UINT, DXGI_MODE_DESC*,
                                                   UINT*);
HRESULT STDMETHODCALLTYPE ou_find_closest_mode(IDXGIOutput*, const DXGI_MODE_DESC*,
                                               DXGI_MODE_DESC*, IUnknown*);
HRESULT STDMETHODCALLTYPE ou_take_ownership(IDXGIOutput*, IUnknown*, BOOL);
void STDMETHODCALLTYPE ou_release_ownership(IDXGIOutput*);
HRESULT STDMETHODCALLTYPE ou_set_display_surface(IDXGIOutput*, IDXGISurface*);
HRESULT STDMETHODCALLTYPE ou_get_display_surface_data(IDXGIOutput*, IDXGISurface*);
HRESULT STDMETHODCALLTYPE ou_get_frame_statistics(IDXGIOutput*, DXGI_FRAME_STATISTICS*);
HRESULT STDMETHODCALLTYPE ou_wait_for_vblank(IDXGIOutput*);
HRESULT STDMETHODCALLTYPE ou_get_gamma_caps(IDXGIOutput*, DXGI_GAMMA_CONTROL_CAPABILITIES*);
HRESULT STDMETHODCALLTYPE ou_set_gamma_control(IDXGIOutput*, const DXGI_GAMMA_CONTROL*);
HRESULT STDMETHODCALLTYPE ou_get_gamma_control(IDXGIOutput*, DXGI_GAMMA_CONTROL*);

void init_vtables(void)
{
    AcquireSRWLockExclusive(&g_vtbl_lock);
    if (!g_vtbl_ready) {
        std::memset(&g_dev_vtbl, 0, sizeof(g_dev_vtbl));
        g_dev_vtbl.QueryInterface = dev_qi;
        g_dev_vtbl.AddRef = dev_addref;
        g_dev_vtbl.Release = dev_release;
        g_dev_vtbl.SetPrivateData = nullptr;
        g_dev_vtbl.SetPrivateDataInterface = nullptr;
        g_dev_vtbl.GetPrivateData = nullptr;
        g_dev_vtbl.GetParent = dev_get_parent;
        g_dev_vtbl.GetAdapter = dev_get_adapter;
        g_dev_vtbl.CreateSurface = nullptr;
        g_dev_vtbl.QueryResourceResidency = nullptr;
        g_dev_vtbl.SetGPUThreadPriority = nullptr;
        g_dev_vtbl.GetGPUThreadPriority = nullptr;
        g_dev_vtbl.SetMaximumFrameLatency = dev_set_max_latency;
        g_dev_vtbl.GetMaximumFrameLatency = dev_get_max_latency;

        std::memset(&g_adapter_vtbl, 0, sizeof(g_adapter_vtbl));
        g_adapter_vtbl.QueryInterface = ad_qi;
        g_adapter_vtbl.AddRef = ad_addref;
        g_adapter_vtbl.Release = ad_release;
        g_adapter_vtbl.SetPrivateData = ad_set_private;
        g_adapter_vtbl.SetPrivateDataInterface = ad_set_private_iface;
        g_adapter_vtbl.GetPrivateData = ad_get_private;
        g_adapter_vtbl.GetParent = ad_get_parent;
        g_adapter_vtbl.EnumOutputs = ad_enum_outputs;
        g_adapter_vtbl.GetDesc = ad_get_desc;
        g_adapter_vtbl.CheckInterfaceSupport = ad_check_iface;
        g_adapter_vtbl.GetDesc1 = ad_get_desc1;

        std::memset(&g_factory_vtbl, 0, sizeof(g_factory_vtbl));
        g_factory_vtbl.QueryInterface = fa_qi;
        g_factory_vtbl.AddRef = fa_addref;
        g_factory_vtbl.Release = fa_release;
        g_factory_vtbl.SetPrivateData = fa_set_private;
        g_factory_vtbl.SetPrivateDataInterface = fa_set_private_iface;
        g_factory_vtbl.GetPrivateData = fa_get_private;
        g_factory_vtbl.GetParent = fa_get_parent;
        g_factory_vtbl.EnumAdapters = fa_enum_adapters;
        g_factory_vtbl.MakeWindowAssociation = fa_make_window_assoc;
        g_factory_vtbl.GetWindowAssociation = fa_get_window_assoc;
        g_factory_vtbl.CreateSwapChain = fa_create_swapchain;
        g_factory_vtbl.CreateSoftwareAdapter = fa_create_software_adapter;
        g_factory_vtbl.EnumAdapters1 = fa_enum_adapters1;
        g_factory_vtbl.IsCurrent = fa_is_current;

        std::memset(&g_output_vtbl, 0, sizeof(g_output_vtbl));
        g_output_vtbl.QueryInterface = ou_qi;
        g_output_vtbl.AddRef = ou_addref;
        g_output_vtbl.Release = ou_release;
        g_output_vtbl.SetPrivateData = ou_set_private;
        g_output_vtbl.SetPrivateDataInterface = ou_set_private_iface;
        g_output_vtbl.GetPrivateData = ou_get_private;
        g_output_vtbl.GetParent = ou_get_parent;
        g_output_vtbl.GetDesc = ou_get_desc;
        g_output_vtbl.GetDisplayModeList = ou_get_display_mode_list;
        g_output_vtbl.FindClosestMatchingMode = ou_find_closest_mode;
        g_output_vtbl.TakeOwnership = ou_take_ownership;
        g_output_vtbl.ReleaseOwnership = ou_release_ownership;
        g_output_vtbl.SetDisplaySurface = ou_set_display_surface;
        g_output_vtbl.GetDisplaySurfaceData = ou_get_display_surface_data;
        g_output_vtbl.GetFrameStatistics = ou_get_frame_statistics;
        g_output_vtbl.WaitForVBlank = ou_wait_for_vblank;
        g_output_vtbl.GetGammaControlCapabilities = ou_get_gamma_caps;
        g_output_vtbl.SetGammaControl = ou_set_gamma_control;
        g_output_vtbl.GetGammaControl = ou_get_gamma_control;
        g_vtbl_ready = 1;
    }
    ReleaseSRWLockExclusive(&g_vtbl_lock);
}

/* ---- shared helpers ------------------------------------------------------ */

bool is_iid(REFIID a, const GUID& b) { return IsEqualGUID(a, b) != 0; }

HRESULT make_factory(IDXGIFactory1* native, IUnknown* outer, IDXGIFactory1** out);
HRESULT make_adapter(IDXGIAdapter1* native, IUnknown* outer, IDXGIAdapter1** out);

HRESULT make_adapter(IDXGIAdapter1* native, IUnknown* outer, IDXGIAdapter1** out)
{
    DxgiAdapter* self;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!native || !outer) return E_POINTER;
    self = (DxgiAdapter*)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*self));
    if (!self) return E_OUTOFMEMORY;
    init_vtables();
    self->lpVtbl = &g_adapter_vtbl;
    self->refs = 1;
    native->AddRef();
    self->real = native;
    outer->AddRef();
    self->outer = outer;
    InterlockedIncrement(&g_adapter_facades);
    *out = (IDXGIAdapter1*)self;
    return S_OK;
}

HRESULT make_factory(IDXGIFactory1* native, IUnknown* outer, IDXGIFactory1** out)
{
    DxgiFactory* self;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!native || !outer) return E_POINTER;
    self = (DxgiFactory*)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*self));
    if (!self) return E_OUTOFMEMORY;
    init_vtables();
    self->lpVtbl = &g_factory_vtbl;
    self->refs = 1;
    native->AddRef();
    self->real = native;
    outer->AddRef();
    self->outer = outer;
    InterlockedIncrement(&g_factory_facades);
    *out = (IDXGIFactory1*)self;
    return S_OK;
}

HRESULT make_output(IDXGIOutput* native, IUnknown* outer, IDXGIOutput** out)
{
    DxgiOutput* self;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!native || !outer) return E_POINTER;
    self = (DxgiOutput*)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*self));
    if (!self) return E_OUTOFMEMORY;
    init_vtables();
    self->lpVtbl = &g_output_vtbl;
    self->refs = 1;
    native->AddRef();
    self->real = native;
    outer->AddRef();
    self->outer = outer;
    InterlockedIncrement(&g_output_facades);
    *out = (IDXGIOutput*)self;
    return S_OK;
}

} // namespace

/* ---- device facade ------------------------------------------------------- */

namespace {

HRESULT STDMETHODCALLTYPE dev_qi(IDXGIDevice1* iface, REFIID iid, void** out)
{
    DxgiDevice* self = (DxgiDevice*)iface;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (is_iid(iid, __uuidof(IUnknown))) {
        /* Identity is the device proxy itself (the facade must not re-query the
         * native device, whose IUnknown can be an inner object). */
        self->outer->AddRef();
        *out = self->outer;
        return S_OK;
    }
    if (is_iid(iid, __uuidof(IDXGIObject)) || is_iid(iid, __uuidof(IDXGIDevice)) ||
        is_iid(iid, __uuidof(IDXGIDevice1))) {
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    return E_NOINTERFACE;
}

ULONG STDMETHODCALLTYPE dev_addref(IDXGIDevice1* iface)
{
    DxgiDevice* self = (DxgiDevice*)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

ULONG STDMETHODCALLTYPE dev_release(IDXGIDevice1* iface)
{
    DxgiDevice* self = (DxgiDevice*)iface;
    LONG refs = InterlockedDecrement(&self->refs);
    if (refs == 0) {
        if (self->real) self->real->Release();
        if (self->adapter) self->adapter->Release();
        if (self->outer) self->outer->Release();
        HeapFree(GetProcessHeap(), 0, self);
    }
    return (ULONG)refs;
}

HRESULT STDMETHODCALLTYPE dev_get_parent(IDXGIDevice1*, REFIID, void** out)
{
    if (out) *out = nullptr;
    return E_NOTIMPL;
}

HRESULT STDMETHODCALLTYPE dev_get_adapter(IDXGIDevice1* iface, IDXGIAdapter** out)
{
    DxgiDevice* self = (DxgiDevice*)iface;
    IDXGIAdapter1* facade = nullptr;
    HRESULT hr;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!self->adapter) return E_NOINTERFACE;
    hr = make_adapter(self->adapter, self->outer, &facade);
    if (FAILED(hr)) return hr;
    *out = (IDXGIAdapter*)facade;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE dev_set_max_latency(IDXGIDevice1* iface, UINT latency)
{
    DxgiDevice* self = (DxgiDevice*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetMaximumFrameLatency(latency);
}

HRESULT STDMETHODCALLTYPE dev_get_max_latency(IDXGIDevice1* iface, UINT* latency)
{
    DxgiDevice* self = (DxgiDevice*)iface;
    if (!latency) return E_POINTER;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetMaximumFrameLatency(latency);
}

/* ---- adapter facade ------------------------------------------------------ */

HRESULT STDMETHODCALLTYPE ad_qi(IDXGIAdapter1* iface, REFIID iid, void** out)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (is_iid(iid, __uuidof(IUnknown))) {
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    if (is_iid(iid, __uuidof(IDXGIObject)) || is_iid(iid, __uuidof(IDXGIAdapter)) ||
        is_iid(iid, __uuidof(IDXGIAdapter1))) {
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    /* IDXGIAdapter2/3/4 are not measured for the console: fail closed. */
    InterlockedIncrement(&g_adapters_refused);
    return E_NOINTERFACE;
}

ULONG STDMETHODCALLTYPE ad_addref(IDXGIAdapter1* iface)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

ULONG STDMETHODCALLTYPE ad_release(IDXGIAdapter1* iface)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    LONG refs = InterlockedDecrement(&self->refs);
    if (refs == 0) {
        if (self->real) self->real->Release();
        if (self->outer) self->outer->Release();
        HeapFree(GetProcessHeap(), 0, self);
    }
    return (ULONG)refs;
}

HRESULT STDMETHODCALLTYPE ad_set_private(IDXGIAdapter1* iface, REFGUID guid, UINT size,
                                         const void* data)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetPrivateData(guid, size, data);
}

HRESULT STDMETHODCALLTYPE ad_set_private_iface(IDXGIAdapter1* iface, REFGUID guid,
                                               const IUnknown* object)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetPrivateDataInterface(guid, object);
}

HRESULT STDMETHODCALLTYPE ad_get_private(IDXGIAdapter1* iface, REFGUID guid, UINT* size,
                                         void* data)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetPrivateData(guid, size, data);
}

HRESULT STDMETHODCALLTYPE ad_get_parent(IDXGIAdapter1* iface, REFIID iid, void** out)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    IDXGIFactory1* native = nullptr;
    IDXGIFactory1* factory = nullptr;
    HRESULT hr;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!self->real) return E_NOTIMPL;
    if (!is_iid(iid, __uuidof(IDXGIFactory1)) && !is_iid(iid, __uuidof(IDXGIFactory))) {
        return E_NOINTERFACE;
    }
    hr = self->real->GetParent(__uuidof(IDXGIFactory1), (void**)&native);
    if (FAILED(hr) || !native) return hr;
    hr = make_factory(native, self->outer, &factory);
    native->Release();
    if (FAILED(hr)) return hr;
    *out = (IDXGIFactory*)factory;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE ad_enum_outputs(IDXGIAdapter1* iface, UINT index, IDXGIOutput** out)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    IDXGIOutput* native = nullptr;
    HRESULT hr;
    InterlockedIncrement(&g_enum_outputs_calls);
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!self->real) return E_NOTIMPL;
    if (index >= g_max_outputs) {
        /* Normal enumeration end, not a failure to hide: the console has one
         * output and the facade does not invent more. */
        return DXGI_ERROR_NOT_FOUND;
    }
    hr = self->real->EnumOutputs(index, &native);
    if (FAILED(hr) || !native) return hr;
    /* Fail closed on an output whose interface level is not supported. */
    {
        IDXGIOutput* probe = nullptr;
        hr = native->QueryInterface(__uuidof(IDXGIOutput), (void**)&probe);
        if (FAILED(hr) || !probe) {
            native->Release();
            InterlockedIncrement(&g_outputs_refused);
            return E_NOINTERFACE;
        }
        probe->Release();
    }
    {
        DXGI_OUTPUT_DESC desc;
        std::memset(&desc, 0, sizeof(desc));
        hr = native->GetDesc(&desc);
        if (FAILED(hr)) {
            native->Release();
            InterlockedIncrement(&g_outputs_refused);
            return hr;
        }
    }
    hr = make_output(native, self->outer, out);
    native->Release();
    if (FAILED(hr)) {
        InterlockedIncrement(&g_outputs_refused);
        return hr;
    }
    return S_OK;
}

HRESULT STDMETHODCALLTYPE ad_get_desc(IDXGIAdapter1* iface, DXGI_ADAPTER_DESC* desc)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    if (!desc) return E_POINTER;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetDesc(desc);
}

HRESULT STDMETHODCALLTYPE ad_check_iface(IDXGIAdapter1* iface, REFGUID module,
                                         LARGE_INTEGER* umd_version)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->CheckInterfaceSupport(module, umd_version);
}

HRESULT STDMETHODCALLTYPE ad_get_desc1(IDXGIAdapter1* iface, DXGI_ADAPTER_DESC1* desc)
{
    DxgiAdapter* self = (DxgiAdapter*)iface;
    if (!desc) return E_POINTER;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetDesc1(desc);
}

/* ---- factory facade ------------------------------------------------------ */

HRESULT STDMETHODCALLTYPE fa_qi(IDXGIFactory1* iface, REFIID iid, void** out)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (is_iid(iid, __uuidof(IUnknown))) {
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    if (is_iid(iid, __uuidof(IDXGIObject)) || is_iid(iid, __uuidof(IDXGIFactory)) ||
        is_iid(iid, __uuidof(IDXGIFactory1))) {
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    /* IDXGIFactory2..7 are not measured for the console: fail closed. */
    return E_NOINTERFACE;
}

ULONG STDMETHODCALLTYPE fa_addref(IDXGIFactory1* iface)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

ULONG STDMETHODCALLTYPE fa_release(IDXGIFactory1* iface)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    LONG refs = InterlockedDecrement(&self->refs);
    if (refs == 0) {
        if (self->real) self->real->Release();
        if (self->outer) self->outer->Release();
        HeapFree(GetProcessHeap(), 0, self);
    }
    return (ULONG)refs;
}

HRESULT STDMETHODCALLTYPE fa_set_private(IDXGIFactory1* iface, REFGUID guid, UINT size,
                                         const void* data)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetPrivateData(guid, size, data);
}

HRESULT STDMETHODCALLTYPE fa_set_private_iface(IDXGIFactory1* iface, REFGUID guid,
                                               const IUnknown* object)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetPrivateDataInterface(guid, object);
}

HRESULT STDMETHODCALLTYPE fa_get_private(IDXGIFactory1* iface, REFGUID guid, UINT* size,
                                         void* data)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetPrivateData(guid, size, data);
}

HRESULT STDMETHODCALLTYPE fa_get_parent(IDXGIFactory1*, REFIID, void** out)
{
    if (out) *out = nullptr;
    return E_NOTIMPL;
}

HRESULT STDMETHODCALLTYPE fa_enum_adapters(IDXGIFactory1* iface, UINT index,
                                           IDXGIAdapter** out)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    IDXGIAdapter* native = nullptr;
    IDXGIAdapter1* adapter1 = nullptr;
    IDXGIAdapter1* facade = nullptr;
    HRESULT hr;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!self->real) return E_NOTIMPL;
    hr = self->real->EnumAdapters(index, &native);
    if (FAILED(hr) || !native) return hr;
    hr = native->QueryInterface(__uuidof(IDXGIAdapter1), (void**)&adapter1);
    native->Release();
    if (FAILED(hr) || !adapter1) {
        InterlockedIncrement(&g_adapters_refused);
        return E_NOINTERFACE;
    }
    hr = make_adapter(adapter1, self->outer, &facade);
    adapter1->Release();
    if (FAILED(hr)) return hr;
    *out = (IDXGIAdapter*)facade;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE fa_make_window_assoc(IDXGIFactory1* iface, HWND window, UINT flags)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->MakeWindowAssociation(window, flags);
}

HRESULT STDMETHODCALLTYPE fa_get_window_assoc(IDXGIFactory1* iface, HWND* window)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    if (!window) return E_POINTER;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetWindowAssociation(window);
}

HRESULT STDMETHODCALLTYPE fa_create_swapchain(IDXGIFactory1*, IUnknown*, HWND,
                                              const DXGI_SWAP_CHAIN_DESC*, IDXGISwapChain** out)
{
    /* The console path is PresentX, not a DXGI swap chain.  Refuse rather than
     * hand the PC factory a proxy device it cannot understand. */
    if (out) *out = nullptr;
    return E_NOTIMPL;
}

HRESULT STDMETHODCALLTYPE fa_create_software_adapter(IDXGIFactory1* iface, HMODULE module,
                                                     IDXGIAdapter** out)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!self->real) return E_NOTIMPL;
    return self->real->CreateSoftwareAdapter(module, out);
}

HRESULT STDMETHODCALLTYPE fa_enum_adapters1(IDXGIFactory1* iface, UINT index,
                                            IDXGIAdapter1** out)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    IDXGIAdapter1* native = nullptr;
    HRESULT hr;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!self->real) return E_NOTIMPL;
    hr = self->real->EnumAdapters1(index, &native);
    if (FAILED(hr) || !native) return hr;
    hr = make_adapter(native, self->outer, out);
    native->Release();
    if (FAILED(hr)) return hr;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE fa_is_current(IDXGIFactory1* iface)
{
    DxgiFactory* self = (DxgiFactory*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->IsCurrent();
}

/* ---- output facade ------------------------------------------------------- */

HRESULT STDMETHODCALLTYPE ou_qi(IDXGIOutput* iface, REFIID iid, void** out)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (is_iid(iid, __uuidof(IUnknown))) {
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    if (is_iid(iid, __uuidof(IDXGIObject)) || is_iid(iid, __uuidof(IDXGIOutput))) {
        InterlockedIncrement(&self->refs);
        *out = iface;
        return S_OK;
    }
    /* IDXGIOutput1..6 are not measured for the console: fail closed. */
    InterlockedIncrement(&g_outputs_refused);
    return E_NOINTERFACE;
}

ULONG STDMETHODCALLTYPE ou_addref(IDXGIOutput* iface)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    return (ULONG)InterlockedIncrement(&self->refs);
}

ULONG STDMETHODCALLTYPE ou_release(IDXGIOutput* iface)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    LONG refs = InterlockedDecrement(&self->refs);
    if (refs == 0) {
        if (self->real) self->real->Release();
        if (self->outer) self->outer->Release();
        HeapFree(GetProcessHeap(), 0, self);
    }
    return (ULONG)refs;
}

HRESULT STDMETHODCALLTYPE ou_set_private(IDXGIOutput* iface, REFGUID guid, UINT size,
                                         const void* data)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetPrivateData(guid, size, data);
}

HRESULT STDMETHODCALLTYPE ou_set_private_iface(IDXGIOutput* iface, REFGUID guid,
                                               const IUnknown* object)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetPrivateDataInterface(guid, object);
}

HRESULT STDMETHODCALLTYPE ou_get_private(IDXGIOutput* iface, REFGUID guid, UINT* size,
                                         void* data)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetPrivateData(guid, size, data);
}

HRESULT STDMETHODCALLTYPE ou_get_parent(IDXGIOutput* iface, REFIID iid, void** out)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    IDXGIAdapter1* native = nullptr;
    IDXGIAdapter1* facade = nullptr;
    HRESULT hr;
    if (!out) return E_POINTER;
    *out = nullptr;
    if (!self->real) return E_NOTIMPL;
    if (!is_iid(iid, __uuidof(IDXGIAdapter1)) && !is_iid(iid, __uuidof(IDXGIAdapter))) {
        return E_NOINTERFACE;
    }
    hr = self->real->GetParent(__uuidof(IDXGIAdapter1), (void**)&native);
    if (FAILED(hr) || !native) return hr;
    hr = make_adapter(native, self->outer, &facade);
    native->Release();
    if (FAILED(hr)) return hr;
    *out = (IDXGIAdapter*)facade;
    return S_OK;
}

HRESULT STDMETHODCALLTYPE ou_get_desc(IDXGIOutput* iface, DXGI_OUTPUT_DESC* desc)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!desc) return E_POINTER;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetDesc(desc);
}

HRESULT STDMETHODCALLTYPE ou_get_display_mode_list(IDXGIOutput* iface, DXGI_FORMAT format,
                                                   UINT flags, DXGI_MODE_DESC* descs,
                                                   UINT* count)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetDisplayModeList(format, flags, count, descs);
}

HRESULT STDMETHODCALLTYPE ou_find_closest_mode(IDXGIOutput* iface, const DXGI_MODE_DESC* mode,
                                               DXGI_MODE_DESC* closest, IUnknown* concern)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->FindClosestMatchingMode(mode, closest, concern);
}

HRESULT STDMETHODCALLTYPE ou_take_ownership(IDXGIOutput* iface, IUnknown* device, BOOL exclusive)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->TakeOwnership(device, exclusive);
}

void STDMETHODCALLTYPE ou_release_ownership(IDXGIOutput* iface)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (self->real) self->real->ReleaseOwnership();
}

HRESULT STDMETHODCALLTYPE ou_set_display_surface(IDXGIOutput* iface, IDXGISurface* surface)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetDisplaySurface(surface);
}

HRESULT STDMETHODCALLTYPE ou_get_display_surface_data(IDXGIOutput* iface, IDXGISurface* dest)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetDisplaySurfaceData(dest);
}

HRESULT STDMETHODCALLTYPE ou_get_frame_statistics(IDXGIOutput* iface,
                                                  DXGI_FRAME_STATISTICS* stats)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!stats) return E_POINTER;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetFrameStatistics(stats);
}

HRESULT STDMETHODCALLTYPE ou_wait_for_vblank(IDXGIOutput* iface)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->WaitForVBlank();
}

HRESULT STDMETHODCALLTYPE ou_get_gamma_caps(IDXGIOutput* iface,
                                            DXGI_GAMMA_CONTROL_CAPABILITIES* caps)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!caps) return E_POINTER;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetGammaControlCapabilities(caps);
}

HRESULT STDMETHODCALLTYPE ou_set_gamma_control(IDXGIOutput* iface, const DXGI_GAMMA_CONTROL* gamma)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!self->real) return E_NOTIMPL;
    return self->real->SetGammaControl(gamma);
}

HRESULT STDMETHODCALLTYPE ou_get_gamma_control(IDXGIOutput* iface, DXGI_GAMMA_CONTROL* gamma)
{
    DxgiOutput* self = (DxgiOutput*)iface;
    if (!gamma) return E_POINTER;
    if (!self->real) return E_NOTIMPL;
    return self->real->GetGammaControl(gamma);
}

} // namespace

/* ---- public API ---------------------------------------------------------- */

extern "C" int devicex_dxgi_is_device_iid(const GUID* iid)
{
    if (!iid) return 0;
    return is_iid(*iid, __uuidof(IDXGIObject)) || is_iid(*iid, __uuidof(IDXGIDevice)) ||
           is_iid(*iid, __uuidof(IDXGIDevice1));
}

extern "C" HRESULT devicex_dxgi_device1_create(void* real_device_raw, void* outer_raw,
                                               void** out)
{
    ID3D12Device* real = (ID3D12Device*)real_device_raw;
    IUnknown* outer = (IUnknown*)outer_raw;
    IDXGIFactory4* factory = nullptr;
    IDXGIAdapter* native_adapter = nullptr;
    IDXGIAdapter1* adapter1 = nullptr;
    IDXGIDevice1* native_dxgi = nullptr;
    DxgiDevice* self;
    LUID luid;
    HRESULT hr;

    if (!out) return E_POINTER;
    *out = nullptr;
    if (!real || !outer) return E_POINTER;

    luid = real->GetAdapterLuid();

    hr = CreateDXGIFactory2(0, __uuidof(IDXGIFactory4), (void**)&factory);
    if (FAILED(hr)) return hr;
    if (!factory) return E_UNEXPECTED;
    hr = factory->EnumAdapterByLuid(luid, __uuidof(IDXGIAdapter), (void**)&native_adapter);
    factory->Release();
    if (FAILED(hr) || !native_adapter) return FAILED(hr) ? hr : E_UNEXPECTED;
    hr = native_adapter->QueryInterface(__uuidof(IDXGIAdapter1), (void**)&adapter1);
    native_adapter->Release();
    if (FAILED(hr) || !adapter1) {
        InterlockedIncrement(&g_adapters_refused);
        return FAILED(hr) ? hr : E_NOINTERFACE;
    }

    /* The real DXGI device is used only to forward frame latency; the facade's
     * GetAdapter still resolves the native adapter by LUID. */
    real->QueryInterface(__uuidof(IDXGIDevice1), (void**)&native_dxgi);

    self = (DxgiDevice*)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(*self));
    if (!self) {
        adapter1->Release();
        if (native_dxgi) native_dxgi->Release();
        return E_OUTOFMEMORY;
    }
    init_vtables();
    self->lpVtbl = &g_dev_vtbl;
    self->refs = 1;
    self->real = native_dxgi;
    self->adapter = adapter1;   /* transfer the reference held above */
    outer->AddRef();
    self->outer = outer;
    InterlockedIncrement(&g_device_facades);
    *out = (IDXGIDevice1*)self;
    return S_OK;
}

extern "C" void devicex_dxgi_set_max_outputs(uint32_t max_outputs)
{
    g_max_outputs = max_outputs ? max_outputs : 1;
}

extern "C" uint32_t devicex_dxgi_get_max_outputs(void)
{
    return g_max_outputs;
}

extern "C" void devicex_dxgi_get_stats(devicex_dxgi_stats* out)
{
    if (!out) return;
    std::memset(out, 0, sizeof(*out));
    out->device_facades = (uint32_t)InterlockedCompareExchange(&g_device_facades, 0, 0);
    out->adapter_facades = (uint32_t)InterlockedCompareExchange(&g_adapter_facades, 0, 0);
    out->factory_facades = (uint32_t)InterlockedCompareExchange(&g_factory_facades, 0, 0);
    out->output_facades = (uint32_t)InterlockedCompareExchange(&g_output_facades, 0, 0);
    out->enum_outputs_calls = (uint32_t)InterlockedCompareExchange(&g_enum_outputs_calls, 0, 0);
    out->outputs_refused = (uint32_t)InterlockedCompareExchange(&g_outputs_refused, 0, 0);
    out->adapters_refused = (uint32_t)InterlockedCompareExchange(&g_adapters_refused, 0, 0);
}

extern "C" void devicex_dxgi_reset_stats(void)
{
    InterlockedExchange(&g_device_facades, 0);
    InterlockedExchange(&g_adapter_facades, 0);
    InterlockedExchange(&g_factory_facades, 0);
    InterlockedExchange(&g_output_facades, 0);
    InterlockedExchange(&g_enum_outputs_calls, 0);
    InterlockedExchange(&g_outputs_refused, 0);
    InterlockedExchange(&g_adapters_refused, 0);
}

/* ---- diagnostic offscreen readback (opt-in) ------------------------------- *
 * Used only by the DEVICEX_LOGICAL_OFFSCREEN_READBACK experiment: a retained
 * READBACK buffer receives a CopyTextureRegion of the offscreen RGBA8 target,
 * recorded on the guest's own list between its draws.  devicex_count_offscreen
 * maps it after the submission fence and counts non-black pixels. */
extern "C" HRESULT devicex_capture_offscreen(void* device_raw, void* list_raw,
                                           void* texture_raw, UINT width,
                                           UINT height, UINT state,
                                           void** out, UINT* row_pitch)
{
    ID3D12Device* device = (ID3D12Device*)device_raw;
    ID3D12GraphicsCommandList* list = (ID3D12GraphicsCommandList*)list_raw;
    ID3D12Resource* texture = (ID3D12Resource*)texture_raw;
    ID3D12Resource* rb = NULL;
    D3D12_HEAP_PROPERTIES hp;
    D3D12_RESOURCE_DESC bd;
    D3D12_RESOURCE_BARRIER bar[2];
    D3D12_TEXTURE_COPY_LOCATION src;
    D3D12_TEXTURE_COPY_LOCATION dst;
    HRESULT hr;
    UINT pitch;
    if (!device || !list || !texture || !out || !row_pitch) return E_POINTER;
    if (!width || !height || width > 16384u || height > 16384u) return E_INVALIDARG;
    pitch = (width * 4u + 255u) & ~255u;
    memset(&hp, 0, sizeof hp);
    hp.Type = D3D12_HEAP_TYPE_READBACK;
    memset(&bd, 0, sizeof bd);
    bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    bd.Width = (UINT64)height * pitch;
    bd.Height = 1;
    bd.DepthOrArraySize = 1;
    bd.MipLevels = 1;
    bd.SampleDesc.Count = 1;
    bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    hr = device->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &bd,
                                         D3D12_RESOURCE_STATE_COPY_DEST, NULL,
                                         IID_PPV_ARGS(&rb));
    if (FAILED(hr)) return hr;
    memset(&bar, 0, sizeof bar);
    bar[0].Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    bar[0].Transition.pResource = texture;
    bar[0].Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    bar[0].Transition.StateBefore = (D3D12_RESOURCE_STATES)state;
    bar[0].Transition.StateAfter = D3D12_RESOURCE_STATE_COPY_SOURCE;
    bar[1] = bar[0];
    bar[1].Transition.StateBefore = D3D12_RESOURCE_STATE_COPY_SOURCE;
    bar[1].Transition.StateAfter = (D3D12_RESOURCE_STATES)state;
    list->ResourceBarrier(1, &bar[0]);
    memset(&src, 0, sizeof src);
    src.pResource = texture;
    src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    src.SubresourceIndex = 0;
    memset(&dst, 0, sizeof dst);
    dst.pResource = rb;
    dst.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    {
        D3D12_RESOURCE_DESC td = texture->GetDesc();
        dst.PlacedFootprint.Footprint.Format =
            (td.Format != DXGI_FORMAT_UNKNOWN) ? td.Format : DXGI_FORMAT_R8G8B8A8_UNORM;
    }
    dst.PlacedFootprint.Footprint.Width = width;
    dst.PlacedFootprint.Footprint.Height = height;
    dst.PlacedFootprint.Footprint.Depth = 1;
    dst.PlacedFootprint.Footprint.RowPitch = pitch;
    list->CopyTextureRegion(&dst, 0, 0, 0, &src, NULL);
    list->ResourceBarrier(1, &bar[1]);
    *out = rb;
    *row_pitch = pitch;
    return S_OK;
}

extern "C" UINT64 devicex_count_offscreen(void* buffer_raw, UINT width,
                                          UINT height, UINT pitch)
{
    ID3D12Resource* rb = (ID3D12Resource*)buffer_raw;
    unsigned char* p = NULL;
    UINT64 n = 0;
    UINT x, y;
    if (!rb || !width || !height || !pitch) return 0;
    if (FAILED(rb->Map(0, NULL, (void**)&p)) || !p) return ~(UINT64)0;
    for (y = 0; y < height; y++) {
        const UINT32* row = (const UINT32*)(p + (UINT64)y * pitch);
        for (x = 0; x < width; x++) {
            if (row[x] & 0x00ffffffu) n++;
        }
    }
    rb->Unmap(0, NULL);
    return n;
}

/* Opt-in RECTLIST expansion: upload a 144-byte expanded vertex buffer (six
 * 24-byte verts) into a committed UPLOAD buffer and return its GPU VA.  The
 * resource is owned by the caller's command-list wrap (per snapshot slot). */
extern "C" HRESULT devicex_upload_rect_vb(void* device_raw, const void* bytes,
                                          void** resource, UINT64* gpu_va)
{
    ID3D12Device* device = (ID3D12Device*)device_raw;
    ID3D12Resource* vb = NULL;
    D3D12_HEAP_PROPERTIES hp;
    D3D12_RESOURCE_DESC bd;
    D3D12_RANGE read_range = {0, 0};
    void* p = NULL;
    HRESULT hr;
    if (!device || !bytes || !resource || !gpu_va) return E_POINTER;
    memset(&hp, 0, sizeof hp);
    hp.Type = D3D12_HEAP_TYPE_UPLOAD;
    hp.CreationNodeMask = 1;
    hp.VisibleNodeMask = 1;
    memset(&bd, 0, sizeof bd);
    bd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    bd.Width = 144;
    bd.Height = 1;
    bd.DepthOrArraySize = 1;
    bd.MipLevels = 1;
    bd.SampleDesc.Count = 1;
    bd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    hr = device->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &bd,
                                       D3D12_RESOURCE_STATE_GENERIC_READ, NULL,
                                       IID_PPV_ARGS(&vb));
    if (FAILED(hr)) return hr;
    hr = vb->Map(0, &read_range, &p);
    if (FAILED(hr) || !p) {
        vb->Release();
        return FAILED(hr) ? hr : E_FAIL;
    }
    memcpy(p, bytes, 144);
    vb->Unmap(0, NULL);
    *resource = vb;
    *gpu_va = vb->GetGPUVirtualAddress();
    return S_OK;
}

/* Debug-layer diagnostic (GDKHOST_D3D12_DEBUG): dump up to 128 stored
 * ID3D12InfoQueue messages into <DEVICEX_PRESENTX_FRAME_DIR>/d3d12-debug.log,
 * then clear the queue.  Process-wide cap (~1024 lines) stops accepting more
 * so the first errored renders stay visible and clearing doesn't run forever. */
static volatile LONG g_iq_dumped = 0;
static void dump_info_queue(void* device_raw, const char* path, int force)
{
    ID3D12Device* device = (ID3D12Device*)device_raw;
    ID3D12InfoQueue* iq = NULL;
    FILE* f;
    UINT64 i, n, start = 0;
    if (!device || !path || !path[0]) return;
    if (!force && InterlockedCompareExchange(&g_iq_dumped, 0, 0) >= 1024) return;
    if (FAILED(device->QueryInterface(IID_PPV_ARGS(&iq))) || !iq) return;
    n = (UINT64)iq->GetNumStoredMessages();
    if (n > 128) {
        if (force) start = n - 128;
        else n = 128;
    }
    f = fopen(path, "a");
    if (f) {
        for (i = start; i < n; i++) {
            SIZE_T size = 0;
            D3D12_MESSAGE* m;
            if (FAILED(iq->GetMessage(i, NULL, &size)) || !size) continue;
            m = (D3D12_MESSAGE*)malloc(size);
            if (!m) continue;
            if (SUCCEEDED(iq->GetMessage(i, m, &size))) {
                fprintf(f, "sev=%d cat=%d id=%d: %s\n", (int)m->Severity,
                        (int)m->Category, (int)m->ID,
                        m->pDescription ? m->pDescription : "");
                InterlockedIncrement(&g_iq_dumped);
            }
            free(m);
        }
        fclose(f);
    }
    iq->ClearStoredMessages();
    iq->Release();
}

extern "C" void devicex_capture_info_queue(void* device, const char* path)
{
    dump_info_queue(device, path, 0);
}

/* Emergency variant: ignores the steady-state cap so the messages that
 * immediately precede a device removal are never masked by earlier noise. */
extern "C" void devicex_capture_info_queue_force(void* device, const char* path)
{
    dump_info_queue(device, path, 1);
}

/* DRED (auto-breadcrumbs + page fault) dump after a device removal.
 * Requires the title's device to have been created with DRED enablement
 * (GDKHOST_D3D12_DRED=1 arms it in the device factory path). */
extern "C" void devicex_capture_dred(void* device_raw, const char* path)
{
    ID3D12Device* device = (ID3D12Device*)device_raw;
    ID3D12DeviceRemovedExtendedData* dred = NULL;
    FILE* f;
    HRESULT hr;
    if (!device || !path || !path[0]) return;
    hr = device->QueryInterface(IID_PPV_ARGS(&dred));
    if (FAILED(hr) || !dred) {
        f = fopen(path, "a");
        if (f) { fprintf(f, "dred: ID3D12DeviceRemovedExtendedData unavailable hr=0x%08lX\n",
                         (unsigned long)hr); fclose(f); }
        return;
    }
    f = fopen(path, "a");
    if (!f) { dred->Release(); return; }
    {
        D3D12_DRED_AUTO_BREADCRUMBS_OUTPUT crumbs = {0};
        HRESULT bhr = dred->GetAutoBreadcrumbsOutput(&crumbs);
        fprintf(f, "dred.breadcrumbs: hr=0x%08lX\n", (unsigned long)bhr);
        if (SUCCEEDED(bhr)) {
            const D3D12_AUTO_BREADCRUMB_NODE* n = crumbs.pHeadAutoBreadcrumbNode;
            UINT nodes = 0;
            for (; n && nodes < 256; n = n->pNext, nodes++) {
                UINT32 done = n->pLastBreadcrumbValue ? *n->pLastBreadcrumbValue : 0;
                UINT32 lo = done >= 4u ? done - 4u : 0u;
                UINT32 hi = done + 4u < n->BreadcrumbCount ? done + 4u : n->BreadcrumbCount;
                UINT32 i;
                fprintf(f, "dred.node %u: list=%p(%s) queue=%p(%s) count=%u completed=%u\n",
                        nodes, (void*)n->pCommandList,
                        n->pCommandListDebugNameA ? n->pCommandListDebugNameA : "?",
                        (void*)n->pCommandQueue,
                        n->pCommandQueueDebugNameA ? n->pCommandQueueDebugNameA : "?",
                        n->BreadcrumbCount, done);
                if (n->pCommandHistory) {
                    if (done < n->BreadcrumbCount) {
                        for (i = lo; i < hi; i++)
                            fprintf(f, "  op[%u]=%u%s\n", i,
                                    (unsigned)n->pCommandHistory[i],
                                    i == done ? " <in-progress" : "");
                    } else {
                        fprintf(f, "  (all %u ops completed)\n", n->BreadcrumbCount);
                    }
                } else {
                    fprintf(f, "  (no command history)\n");
                }
            }
            if (!nodes) fprintf(f, "dred.breadcrumbs: no nodes\n");
        }
    }
    {
        D3D12_DRED_PAGE_FAULT_OUTPUT pf{};
        HRESULT phr = dred->GetPageFaultAllocationOutput(&pf);
        fprintf(f, "dred.pagefault: hr=0x%08lX va=0x%llX\n", (unsigned long)phr,
                (unsigned long long)pf.PageFaultVA);
        if (SUCCEEDED(phr)) {
            const D3D12_DRED_ALLOCATION_NODE* a = pf.pHeadExistingAllocationNode;
            const D3D12_DRED_ALLOCATION_NODE* r = pf.pHeadRecentFreedAllocationNode;
            UINT k = 0;
            for (; a && k < 8; a = a->pNext, k++)
                fprintf(f, "dred.alloc[%u]: type=%d name=%s\n", k, (int)a->AllocationType,
                        a->ObjectNameA ? a->ObjectNameA : "?");
            k = 0;
            for (; r && k < 8; r = r->pNext, k++)
                fprintf(f, "dred.freed[%u]: type=%d name=%s\n", k, (int)r->AllocationType,
                        r->ObjectNameA ? r->ObjectNameA : "?");
            if (!pf.pHeadExistingAllocationNode && !pf.pHeadRecentFreedAllocationNode)
                fprintf(f, "dred.pagefault: no allocation nodes\n");
        }
    }
    fclose(f);
    dred->Release();
}

extern "C" uint64_t devicex_query_ram_mb(void)
{
    typedef struct {
        DWORD cb;
        DWORD PageFaultCount;
        SIZE_T PeakWorkingSetSize;
        SIZE_T WorkingSetSize;
        SIZE_T QuotaPeakPagedPoolUsage;
        SIZE_T QuotaPagedPoolUsage;
        SIZE_T QuotaPeakNonPagedPoolUsage;
        SIZE_T QuotaNonPagedPoolUsage;
        SIZE_T PagefileUsage;
        SIZE_T PeakPagefileUsage;
    } PmcMini;
    typedef BOOL (WINAPI* FnMemInfo)(HANDLE, PmcMini*, DWORD);
    static FnMemInfo fn = NULL;
    static int resolved = 0;
    if (!resolved) {
        HMODULE k32 = GetModuleHandleA("kernel32.dll");
        if (k32) fn = (FnMemInfo)(void*)GetProcAddress(k32, "K32GetProcessMemoryInfo");
        resolved = 1;
    }
    if (!fn) return 0;
    PmcMini pmc = {};
    pmc.cb = sizeof(pmc);
    if (!fn(GetCurrentProcess(), &pmc, sizeof(pmc))) return 0;
    return (uint64_t)(pmc.WorkingSetSize >> 20);
}

extern "C" int devicex_query_gpu_stats(void* device_raw, uint64_t* used_mb,
                                       uint64_t* budget_mb, wchar_t* name,
                                       size_t name_cap)
{
    static IDXGIAdapter3* cached_adapter = NULL;
    static void* cached_device = NULL;
    static wchar_t cached_name[48] = {0};
    if (used_mb) *used_mb = 0;
    if (budget_mb) *budget_mb = 0;
    if (!device_raw) return 0;
    if (cached_device != device_raw) {
        if (cached_adapter) { cached_adapter->Release(); cached_adapter = NULL; }
        cached_name[0] = 0;
        cached_device = device_raw;
        ID3D12Device* dev = static_cast<ID3D12Device*>(device_raw);
        LUID luid = dev->GetAdapterLuid();
        IDXGIFactory4* fac = NULL;
        if (SUCCEEDED(CreateDXGIFactory1(__uuidof(IDXGIFactory4), (void**)&fac)) && fac) {
            IDXGIAdapter1* ad1 = NULL;
            if (SUCCEEDED(fac->EnumAdapterByLuid(luid, __uuidof(IDXGIAdapter1), (void**)&ad1)) && ad1) {
                DXGI_ADAPTER_DESC1 desc = {};
                if (SUCCEEDED(ad1->GetDesc1(&desc))) {
                    const wchar_t* s = desc.Description;
                    if (wcsncmp(s, L"NVIDIA GeForce ", 15) == 0) s += 15;
                    else if (wcsncmp(s, L"NVIDIA ", 7) == 0) s += 7;
                    else if (wcsncmp(s, L"AMD Radeon(TM) ", 15) == 0) s += 15;
                    else if (wcsncmp(s, L"AMD Radeon ", 11) == 0) s += 11;
                    else if (wcsncmp(s, L"Intel(R) ", 9) == 0) s += 9;
                    wcsncpy(cached_name, s, 47);
                    cached_name[47] = 0;
                }
                ad1->QueryInterface(__uuidof(IDXGIAdapter3), (void**)&cached_adapter);
                ad1->Release();
            }
            fac->Release();
        }
    }
    if (name && name_cap > 0) {
        wcsncpy(name, cached_name, name_cap - 1);
        name[name_cap - 1] = 0;
    }
    if (!cached_adapter) return 0;
    DXGI_QUERY_VIDEO_MEMORY_INFO vmi = {};
    if (FAILED(cached_adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &vmi)))
        return 0;
    if (used_mb) *used_mb = (uint64_t)(vmi.CurrentUsage >> 20);
    if (budget_mb) *budget_mb = (uint64_t)(vmi.Budget >> 20);
    return 1;
}
