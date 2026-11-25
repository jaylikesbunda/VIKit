/* d3d12_xbox.c -- D3D12XboxCreateDevice / D3D12XboxSetProcessDebugFlags
 * stand-ins (see gdkhost/xbox_standins.h for signatures and provenance).
 *
 * The device is a real PC ID3D12Device wrapped in strict Xbox-ABI mode by
 * tools/devicex-proxy (compiled unmodified via devicex_bridge.c). The proxy
 * owns every slot translation and refusal; no guest call sees a raw device.
 */
#define COBJMACROS
#include "internal.h"
#include "gdkhost/xbox_standins.h"
#include "d3d12_xbox_internal.h"
#include "../../devicex-proxy/include/devicex/devicex_proxy.h"

#include <d3d12.h>
#include <dxgi1_4.h>
#include <stdarg.h>
#include <stdlib.h>

/* Local IID copies (SDK 10.0.26100: shared/dxgi1_4.h, um/d3d12sdklayers.h,
 * um/d3d12.h), so no uuid import library is needed. */
static const IID k_iid_factory4 =
    { 0x1bc6ea02, 0xef36, 0x464f, { 0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a } };
static const IID k_iid_debug =
    { 0x344488b7, 0x6846, 0x474b, { 0xb9, 0x89, 0xf0, 0x27, 0x44, 0x82, 0x45, 0xe0 } };
static const IID k_iid_info_queue =
    { 0x0742a90b, 0xc387, 0x483f, { 0xb9, 0x46, 0x30, 0xa7, 0xe4, 0xe6, 0x14, 0x58 } };
static const IID k_iid_adapter =
    { 0x2411e7e1, 0x12ac, 0x4ccf, { 0xbd, 0x14, 0x97, 0x98, 0xe8, 0x53, 0x4d, 0xc0 } };
static const IID k_iid_device =
    { 0x189819f1, 0x1db6, 0x4b57, { 0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7 } };

/* Agility SDK device factory (SDK 10.0.26100 um/d3d12.h lines 29514-29517,
 * 35760-35761).  Used only for the debug layer when System32 has no
 * d3d12SDKLayers.dll and GDKHOST_D3D12_SDK_PATH names a redistributable
 * folder (D3D12Core.dll + d3d12SDKLayers.dll). */
static const IID k_clsid_sdk_config =
    { 0x7cda6aca, 0xa03e, 0x49c8, { 0x94, 0x58, 0x03, 0x34, 0xd2, 0x0e, 0x07, 0xce } };
static const IID k_iid_sdk_config1 =
    { 0x8aaf9303, 0xad25, 0x48b9, { 0x9a, 0x57, 0xd9, 0xc3, 0x7e, 0x00, 0x9d, 0x9f } };
static const IID k_iid_device_factory =
    { 0x61f307d3, 0xd34e, 0x4e7c, { 0x83, 0x74, 0x3b, 0xa4, 0xde, 0x23, 0xcc, 0xcb } };
static const IID k_clsid_debug =
    { 0xf2352aeb, 0xdd84, 0x49fe, { 0xb9, 0x7b, 0xa9, 0xdc, 0xfd, 0xcc, 0x1b, 0x4f } };

typedef HRESULT (WINAPI* fn_create_device)(IUnknown*, D3D_FEATURE_LEVEL, REFIID, void**);
typedef HRESULT (WINAPI* fn_get_interface)(REFCLSID, REFIID, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_create_factory)(void*, UINT, LPCSTR, REFIID, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_get_config)(void*, REFCLSID, REFIID, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_factory_create)(void*, IUnknown*, D3D_FEATURE_LEVEL,
                                                       REFIID, void**);
typedef HRESULT (WINAPI* fn_get_debug)(REFIID, void**);
typedef HRESULT (WINAPI* fn_create_factory2)(UINT, REFIID, void**);
typedef HRESULT (STDMETHODCALLTYPE* fn_qi)(void*, REFIID, void**);
typedef ULONG (STDMETHODCALLTYPE* fn_release)(void*);

static SRWLOCK g_lock = SRWLOCK_INIT;
static gdkhost_d3d12x_stats g_stats;

static void dlog(int level, const char* fmt, ...)
{
    char line[512];
    va_list ap;
    int n = snprintf(line, sizeof line, "standin: d3d12_xs.dll!");
    va_start(ap, fmt);
    vsnprintf(line + n, sizeof line - (size_t)n, fmt, ap);
    va_end(ap);
    gdkhost_log(level, line);
}

static void DEVICEX_CALL devicex_sink(void* context, const char* line)
{
    char out[600];
    (void)context;
    snprintf(out, sizeof out, "standin: d3d12_xs.dll!D3D12XboxCreateDevice proxy: %s",
             line ? line : "");
    gdkhost_log(1, out);
}

/* ---------------------------------------------------------------- */
/* device creation                                                  */
/* ---------------------------------------------------------------- */
static int env_is(const char* name, const char* value)
{
    char v[16];
    DWORD n = GetEnvironmentVariableA(name, v, sizeof v);
    return n && n < sizeof v && _stricmp(v, value) == 0;
}

static int readable(const void* p, size_t n)
{
    MEMORY_BASIC_INFORMATION mbi;
    uintptr_t cur = (uintptr_t)p, end = cur + n;
    if (!p) return 0;
    while (cur < end) {
        if (VirtualQuery((LPCVOID)cur, &mbi, sizeof mbi) != sizeof mbi) return 0;
        if (mbi.State != MEM_COMMIT || (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)))
            return 0;
        cur = (uintptr_t)mbi.BaseAddress + mbi.RegionSize;
    }
    return 1;
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12x_create_device(
    void* adapter, const void* params, const gdkhost_guid* riid, void** device)
{
    fn_create_device create = (fn_create_device)gdkhost__d3d12_proc("D3D12CreateDevice");
    IDXGIAdapter* warp_adapter = NULL;
    ID3D12Device* real = NULL;
    void* proxy = NULL;
    void* out = NULL;
    HRESULT hr;
    int want_warp = env_is("GDKHOST_D3D12_ADAPTER", "warp");
    int want_debug = env_is("GDKHOST_D3D12_DEBUG", "1");
    int debug_active = 0;
    uint32_t pver = 0, pdbg = 0;
    devicex_config cfg;
    void* factory = NULL;

    if (device) *device = NULL;
    if (!device || !riid) {
        dlog(1, "D3D12XboxCreateDevice: NULL riid/device -> E_POINTER");
        return GDKHOST_E_POINTER;
    }
    if (adapter) {
        dlog(1, "D3D12XboxCreateDevice: non-NULL console adapter %p refused "
                "(E_INVALIDARG); only the default adapter is supported", adapter);
        return GDKHOST_E_INVALIDARG;
    }
    if (params && readable(params, 8)) {
        pver = ((const uint32_t*)params)[0];
        pdbg = ((const uint32_t*)params)[1];
    }
    if (!create) {
        dlog(0, "D3D12XboxCreateDevice: System32 d3d12.dll!D3D12CreateDevice missing");
        return GDKHOST_E_HOST_MISSING;
    }

    if (env_is("GDKHOST_D3D12_DRED", "1")) {
        static const GUID iid_dred_settings =
            { 0x82bc481cu, 0x6b9bu, 0x4030u, { 0xae, 0xdb, 0x7e, 0xe3, 0xd1, 0xdf, 0x1e, 0x63 } };
        fn_get_debug get_debug = (fn_get_debug)gdkhost__d3d12_proc("D3D12GetDebugInterface");
        ID3D12DeviceRemovedExtendedDataSettings* settings = NULL;
        HRESULT dhr = get_debug ? get_debug(&iid_dred_settings, (void**)&settings) : E_NOTIMPL;
        if (SUCCEEDED(dhr) && settings) {
            ID3D12DeviceRemovedExtendedDataSettings_SetAutoBreadcrumbsEnablement(
                settings, D3D12_DRED_ENABLEMENT_FORCED_ON);
            ID3D12DeviceRemovedExtendedDataSettings_SetPageFaultEnablement(
                settings, D3D12_DRED_ENABLEMENT_FORCED_ON);
            ID3D12DeviceRemovedExtendedDataSettings_Release(settings);
        }
        dlog(1, "D3D12 DRED settings -> 0x%08lX", (unsigned long)dhr);
    }

    if (want_debug) {
        fn_get_debug get_debug = (fn_get_debug)gdkhost__d3d12_proc("D3D12GetDebugInterface");
        ID3D12Debug* dbg = NULL;
        HRESULT dhr = get_debug ? get_debug(&k_iid_debug, (void**)&dbg) : E_NOTIMPL;
        const char* source = "System32";
        if (FAILED(dhr) || !dbg) {
            dlog(1, "D3D12GetDebugInterface(System32) -> 0x%08lX%s",
                 (unsigned long)dhr, SUCCEEDED(dhr) ? " (no interface)" : "");
            /* Agility SDK factory with its own debug layer. */
            const char* path = getenv("GDKHOST_D3D12_SDK_PATH");
            const char* ver = getenv("GDKHOST_D3D12_SDK_VERSION");
            fn_get_interface get_if = (fn_get_interface)gdkhost__d3d12_proc("D3D12GetInterface");
            void* config = NULL;
            if (path && *path && get_if &&
                SUCCEEDED(get_if(&k_clsid_sdk_config, &k_iid_sdk_config1, &config)) && config) {
                UINT sdk = ver && *ver ? (UINT)strtoul(ver, NULL, 0) : 619u;
                HRESULT fhr = ((fn_create_factory)(*(void***)config)[4])(
                    config, sdk, path, &k_iid_device_factory, &factory);
                ((fn_release)(*(void***)config)[2])(config);
                if (SUCCEEDED(fhr) && factory) {
                    source = "Agility SDK factory";
                    dhr = ((fn_get_config)(*(void***)factory)[7])(
                        factory, &k_clsid_debug, &k_iid_debug, (void**)&dbg);
                    if (FAILED(dhr) || !dbg) {
                        dlog(1, "Agility SDK debug interface -> 0x%08lX%s",
                             (unsigned long)dhr, SUCCEEDED(dhr) ? " (no interface)" : "");
                        ((fn_release)(*(void***)factory)[2])(factory);
                        factory = NULL;
                    }
                } else {
                    dlog(1, "D3D12XboxCreateDevice: Agility SDK factory (version %u, %s) "
                            "failed 0x%08lX", sdk, path, (unsigned long)fhr);
                }
            }
        }
        if (SUCCEEDED(dhr) && dbg) {
            ID3D12Debug_EnableDebugLayer(dbg);
            ID3D12Debug_Release(dbg);
            dlog(2, "%s debug interface -> 0x%08lX; EnableDebugLayer called before device creation",
                 source, (unsigned long)dhr);
        } else {
            dlog(1, "D3D12XboxCreateDevice: debug layer requested but not initialized");
        }
    }

    if (want_warp) {
        HMODULE dxgi = (HMODULE)gdkhost__load_system(L"dxgi.dll");
        fn_create_factory2 cf = dxgi
            ? (fn_create_factory2)(void*)GetProcAddress(dxgi, "CreateDXGIFactory2") : NULL;
        IDXGIFactory4* factory = NULL;
        if (!cf || FAILED(cf(0, &k_iid_factory4, (void**)&factory)) || !factory) {
            dlog(0, "D3D12XboxCreateDevice: DXGI factory unavailable for WARP");
            hr = (HRESULT)0x887A0004L; /* DXGI_ERROR_UNSUPPORTED */
            goto out;
        }
        hr = IDXGIFactory4_EnumWarpAdapter(factory, &k_iid_adapter, (void**)&warp_adapter);
        IDXGIFactory4_Release(factory);
        if (FAILED(hr)) goto out;
    }

    if (factory) {
        hr = ((fn_factory_create)(*(void***)factory)[9])(
            factory, (IUnknown*)warp_adapter, D3D_FEATURE_LEVEL_11_0, &k_iid_device,
            (void**)&real);
    } else {
        hr = create((IUnknown*)warp_adapter, D3D_FEATURE_LEVEL_11_0, &k_iid_device,
                    (void**)&real);
    }
    if (FAILED(hr) || !real) goto out;
    if (want_debug) {
        /* Verify the layer on this device, not merely the installed DLL or
         * the void EnableDebugLayer call. Never expose this host interface. */
        ID3D12InfoQueue* queue = NULL;
        HRESULT qhr = ID3D12Device_QueryInterface(real, &k_iid_info_queue, (void**)&queue);
        debug_active = SUCCEEDED(qhr) && queue != NULL;
        if (queue) ID3D12InfoQueue_Release(queue);
        dlog(debug_active ? 2 : 1, "%s device ID3D12InfoQueue -> 0x%08lX; debug layer %s",
             want_warp ? "WARP" : "default adapter", (unsigned long)qhr,
             debug_active ? "active" : "not confirmed");
    }

    memset(&cfg, 0, sizeof cfg);
    cfg.struct_size = (uint32_t)sizeof cfg;
    cfg.version = DEVICEX_CONFIG_VERSION;
    cfg.log_limit = 256;
    cfg.flags = DEVICEX_FLAG_XBOX_ABI;
    cfg.log_sink = devicex_sink;
    hr = devicex_proxy_create(real, &cfg, &proxy);
    ID3D12Device_Release(real);
    real = NULL;
    if (FAILED(hr) || !proxy) goto out;

    hr = ((fn_qi)(*(void***)proxy)[0])(proxy, (REFIID)riid, &out);
    ((fn_release)(*(void***)proxy)[2])(proxy);   /* QI holds the reference */
    if (FAILED(hr)) out = NULL;

out:
    if (SUCCEEDED(hr) && !out) hr = E_FAIL;
    if (warp_adapter) IDXGIAdapter_Release(warp_adapter);
    if (factory) ((fn_release)(*(void***)factory)[2])(factory);
    AcquireSRWLockExclusive(&g_lock);
    g_stats.last_create_hr = (int32_t)hr;
    g_stats.last_debug_flags = pdbg;
    g_stats.last_params_version = pver;
    g_stats.debug_layer = debug_active ? 1u : 0u;
    if (SUCCEEDED(hr)) {
        g_stats.devices_created++;
        g_stats.warp = want_warp ? 1u : 0u;
    } else {
        g_stats.devices_failed++;
    }
    ReleaseSRWLockExclusive(&g_lock);
    dlog(SUCCEEDED(hr) ? 2 : 0,
         "D3D12XboxCreateDevice(params version 0x%08X, debug flags 0x%X) -> 0x%08lX "
         "(%s adapter%s; strict Xbox-ABI proxy)",
         pver, pdbg, (unsigned long)hr, want_warp ? "WARP" : "default hardware",
         want_debug ? (debug_active ? ", debug layer active" : ", debug layer not confirmed") : "");
    if (FAILED(hr)) return (gdkhost_hresult)hr;
    *device = out;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12x_set_process_debug_flags(uint32_t flags)
{
    AcquireSRWLockExclusive(&g_lock);
    g_stats.last_debug_flags = flags;
    ReleaseSRWLockExclusive(&g_lock);
    dlog(2, "D3D12XboxSetProcessDebugFlags(0x%X) -> S_OK (no-op on the host)", flags);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12x_get_stats(gdkhost_d3d12x_stats* stats)
{
    if (!stats) return GDKHOST_E_POINTER;
    AcquireSRWLockExclusive(&g_lock);
    *stats = g_stats;
    ReleaseSRWLockExclusive(&g_lock);
    stats->struct_size = (uint32_t)sizeof *stats;
    stats->version = 1;
    stats->root_signatures_rejected = (uint64_t)gdkhost__rs_rejected;
    stats->root_signatures_masked = (uint64_t)gdkhost__rs_masked;
    stats->last_rejected_flags = (uint32_t)gdkhost__rs_last_flags;
    stats->last_refused_slot = 0xFFFFFFFFu;
    return GDKHOST_S_OK;
}
