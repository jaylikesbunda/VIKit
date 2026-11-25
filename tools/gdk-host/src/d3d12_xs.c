/* d3d12_xs.c -- forward the PC-compatible d3d12_xs subset to d3d12.dll.
 *
 * Root-signature flag policy (testbed finding: Xbox root-signature flag bits
 * 0x03000000 are rejected by PC D3D12): bits outside the PC-known
 * D3D12_ROOT_SIGNATURE_FLAGS mask are masked off a private copy and forwarded
 * by default (the title passes 0x03000000 and must get a signature back).
 * GDKHOST_D3D12_PROBE=1 masks them too and says so; the old strict refusal is
 * still reachable with GDKHOST_D3D12_STRICT_ROOTSIG=1.  Every path is logged,
 * once per distinct console-only bit pattern.
 */
#include "internal.h"
#include "gdkhost/xbox_standins.h"
#include "d3d12_xbox_internal.h"

#include <stdlib.h>

/* IID_ID3D12Device -- SOURCED: SDK 10.0.26100 um/d3d12.h line 35712. */
GDKHOST_API const gdkhost_guid gdkhost_iid_ID3D12Device = {
    0x189819F1u, 0x1DB6u, 0x4B57u,
    { 0xBEu, 0x54u, 0x18u, 0x21u, 0x33u, 0x9Bu, 0x85u, 0xF7u }
};

volatile LONG64 gdkhost__rs_rejected;
volatile LONG64 gdkhost__rs_masked;
volatile LONG gdkhost__rs_last_flags;
static volatile LONG g_probe_override = -1;

void GDKHOST_CALL gdkhost_d3d12_set_probe_mode(int32_t mode)
{
    InterlockedExchange(&g_probe_override, (LONG)mode);
}

static int probe_mode(void)
{
    LONG o = InterlockedCompareExchange(&g_probe_override, 0, 0);
    const char* env;
    if (o >= 0) return o != 0;
    env = getenv("GDKHOST_D3D12_PROBE");
    return env && env[0] == '1';
}

static int strict_rootsig(void)
{
    /* Use the Win32 environment: callers (and tests) set the switch with
     * SetEnvironmentVariable, which getenv does not observe under UCRT. */
    char v[8];
    DWORD n = GetEnvironmentVariableA("GDKHOST_D3D12_STRICT_ROOTSIG", v, sizeof v);
    return n == 1 && v[0] == '1';
}

/* Console-only bit patterns are logged once each: the title repeats the same
 * 0x03000000 word on every root signature, so a per-call line would bury the
 * log.  extra is never 0 at a call site, so 0 marks a free slot. */
#define RS_SEEN_SLOTS 8
static volatile LONG g_rs_seen[RS_SEEN_SLOTS];
static volatile LONG g_rs_seen_count;
static volatile LONG g_rs_seen_full_logged;

/* 1 the first time this pattern is seen, 2 once when the table is full,
 * 0 afterwards. */
static int rs_pattern_first_sighting(uint32_t extra)
{
    LONG n = InterlockedCompareExchange(&g_rs_seen_count, 0, 0);
    LONG i;
    for (i = 0; i < n; i++)
        if ((uint32_t)g_rs_seen[i] == extra) return 0;
    if (n < RS_SEEN_SLOTS &&
        InterlockedCompareExchange(&g_rs_seen[n], (LONG)extra, 0) == 0) {
        InterlockedCompareExchange(&g_rs_seen_count, n + 1, n);
        return 1;
    }
    if (n >= RS_SEEN_SLOTS && InterlockedExchange(&g_rs_seen_full_logged, 1) == 0)
        return 2;
    return 0;
}

/* Returns S_OK when the flags may be forwarded (console-only bits masked into
 * *forward_flags), E_INVALIDARG when GDKHOST_D3D12_STRICT_ROOTSIG=1 asks for
 * the old refusal. */
#if defined(__GNUC__)
__attribute__((unused))
#endif
static gdkhost_hresult root_flags_policy(const char* api, uint32_t flags,
                                         uint32_t* forward_flags)
{
    uint32_t extra = flags & ~GDKHOST_D3D12_ROOT_SIGNATURE_PC_FLAGS;
    char line[256];
    int probe = probe_mode();
    int seen;
    *forward_flags = flags;
    if (!extra) return GDKHOST_S_OK;
    InterlockedExchange(&gdkhost__rs_last_flags, (LONG)extra);
    if (!probe && strict_rootsig()) {
        InterlockedIncrement64(&gdkhost__rs_rejected);
        snprintf(line, sizeof line,
                 "standin: d3d12_xs.dll!%s console-only root-signature flag bits "
                 "0x%08X refused with E_INVALIDARG "
                 "(GDKHOST_D3D12_STRICT_ROOTSIG=1)", api, extra);
        gdkhost_log(1, line);
        return GDKHOST_E_INVALIDARG;
    }
    InterlockedIncrement64(&gdkhost__rs_masked);
    *forward_flags = flags & GDKHOST_D3D12_ROOT_SIGNATURE_PC_FLAGS;
    seen = rs_pattern_first_sighting(extra);
    if (seen == 1) {
        if (probe) {
            snprintf(line, sizeof line,
                     "standin: d3d12_xs.dll!%s console-only root-signature flag "
                     "bits 0x%08X masked (GDKHOST_D3D12_PROBE=1; not a fidelity "
                     "claim)", api, extra);
        } else {
            snprintf(line, sizeof line,
                     "standin: d3d12_xs.dll!%s console-only root-signature flag "
                     "bits 0x%08X masked and forwarded (no PC D3D12 bit; "
                     "GDKHOST_D3D12_STRICT_ROOTSIG=1 refuses instead)", api, extra);
        }
        gdkhost_log(1, line);
    } else if (seen == 2) {
        snprintf(line, sizeof line,
                 "standin: d3d12_xs.dll!%s more than %d distinct console-only "
                 "root-signature flag patterns; further ones are masked silently",
                 api, RS_SEEN_SLOTS);
        gdkhost_log(2, line);
    }
    return GDKHOST_S_OK;
}

GDKHOST_API const gdkhost_guid gdkhost_iid_ID3D12RootSignatureDeserializer = {
    0x34AB647Bu, 0x3CC8u, 0x46ACu,
    { 0x84u, 0x1Bu, 0xC0u, 0x96u, 0x56u, 0x45u, 0xC0u, 0x46u }
};

typedef long (GDKHOST_CALL* fn_serialize_versioned)(const void*, void**, void**);
typedef long (GDKHOST_CALL* fn_create_deserializer)(const void*, size_t,
                                                    const void*, void**);
typedef long (GDKHOST_CALL* fn_create_versioned_deserializer)(const void*, size_t,
                                                             const void*, void**);
typedef long (GDKHOST_CALL* fn_serialize_root_signature)(const void*, int,
                                                         void**, void**);
typedef long (GDKHOST_CALL* fn_create_device)(void*, int, const void*, void**);
typedef long (GDKHOST_CALL* fn_get_debug_interface)(const void*, void**);
typedef long (GDKHOST_CALL* fn_get_interface)(const void*, const void*, void**);

typedef struct d3d12_state {
    void* module;
    fn_serialize_versioned serialize_versioned;
    fn_create_deserializer create_deserializer;
    fn_create_versioned_deserializer create_versioned_deserializer;
    fn_serialize_root_signature serialize_root_signature;
    fn_create_device create_device;
    fn_get_debug_interface get_debug_interface;
    fn_get_interface get_interface;
    uint32_t attempted;
} d3d12_state;

static INIT_ONCE g_d3d12_once = INIT_ONCE_STATIC_INIT;
static d3d12_state g_d3d12;

static BOOL CALLBACK d3d12_init(PINIT_ONCE once, PVOID parameter, PVOID* context)
{
    (void)once;
    (void)parameter;
    (void)context;

#if GDKHOST_ENABLE_HOST_BACKENDS
    g_d3d12.attempted = 1;
    g_d3d12.module = gdkhost__load_system(L"d3d12.dll");
    if (!g_d3d12.module) {
        gdkhost_log(1, "d3d12.dll not found in System32");
        return TRUE;
    }
    g_d3d12.serialize_versioned = (fn_serialize_versioned)
        gdkhost__symbol(g_d3d12.module, "D3D12SerializeVersionedRootSignature");
    g_d3d12.create_deserializer = (fn_create_deserializer)
        gdkhost__symbol(g_d3d12.module, "D3D12CreateRootSignatureDeserializer");
    g_d3d12.create_versioned_deserializer = (fn_create_versioned_deserializer)
        gdkhost__symbol(g_d3d12.module,
                        "D3D12CreateVersionedRootSignatureDeserializer");
    g_d3d12.serialize_root_signature = (fn_serialize_root_signature)
        gdkhost__symbol(g_d3d12.module, "D3D12SerializeRootSignature");
    g_d3d12.create_device = (fn_create_device)
        gdkhost__symbol(g_d3d12.module, "D3D12CreateDevice");
    g_d3d12.get_debug_interface = (fn_get_debug_interface)
        gdkhost__symbol(g_d3d12.module, "D3D12GetDebugInterface");
    g_d3d12.get_interface = (fn_get_interface)
        gdkhost__symbol(g_d3d12.module, "D3D12GetInterface");
    gdkhost_log(2, "d3d12.dll loaded from System32 for d3d12_xs forwarding");
#else
    g_d3d12.attempted = 1;
    gdkhost_log(2, "d3d12 forwarding disabled by GDKHOST_ENABLE_HOST_BACKENDS=0");
#endif
    return TRUE;
}

static d3d12_state* d3d12_get(void)
{
    InitOnceExecuteOnce(&g_d3d12_once, d3d12_init, NULL, NULL);
    return &g_d3d12;
}

gdkhost_bool GDKHOST_CALL gdkhost_d3d12_available(void)
{
    d3d12_state* s = d3d12_get();
    return (s->module && s->serialize_versioned && s->create_deserializer)
               ? GDKHOST_TRUE : GDKHOST_FALSE;
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_get_info(gdkhost_d3d12_info* info)
{
    d3d12_state* s;

    if (!info) return GDKHOST_E_POINTER;
    if (info->struct_size != 0 && info->struct_size < sizeof(*info))
        return GDKHOST_E_INVALIDARG;
    if (info->version != 0 && info->version != GDKHOST_D3D12_INFO_VERSION)
        return GDKHOST_E_INVALIDARG;

    s = d3d12_get();
    memset(info, 0, sizeof(*info));
    info->struct_size = (uint32_t)sizeof(*info);
    info->version = GDKHOST_D3D12_INFO_VERSION;
    info->module_loaded = s->module ? 1u : 0u;
    info->serialize_versioned_root_signature =
        s->serialize_versioned ? 1u : 0u;
    info->create_root_signature_deserializer =
        s->create_deserializer ? 1u : 0u;
    info->create_versioned_root_signature_deserializer =
        s->create_versioned_deserializer ? 1u : 0u;
    info->serialize_root_signature = s->serialize_root_signature ? 1u : 0u;
    info->create_device = s->create_device ? 1u : 0u;
    info->get_debug_interface = s->get_debug_interface ? 1u : 0u;
    info->get_interface = s->get_interface ? 1u : 0u;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_serialize_versioned_root_signature(
    const gdkhost_d3d12_versioned_root_signature_desc* desc,
    void** blob, void** error_blob)
{
#if GDKHOST_ENABLE_HOST_BACKENDS
    d3d12_state* s;
#endif

    if (blob) *blob = NULL;
    if (error_blob) *error_blob = NULL;
    if (!desc || !blob) return GDKHOST_E_INVALIDARG;
#if !GDKHOST_ENABLE_HOST_BACKENDS
    return GDKHOST_E_NOTIMPL;
#else
    s = d3d12_get();
    if (!s->module) return GDKHOST_E_HOST_MISSING;
    if (!s->serialize_versioned) return GDKHOST_E_PROC_MISSING;
    {
        gdkhost_hresult shr;
        if (desc->version >= GDKHOST_D3D_ROOT_SIGNATURE_VERSION_1_0 &&
            desc->version <= 3 /* 1_2 shares the layout of the first fields */) {
            uint32_t forward = 0;
            gdkhost_hresult hr = root_flags_policy("D3D12SerializeVersionedRootSignature",
                                                   desc->desc.desc_1_0.flags, &forward);
            if (hr != GDKHOST_S_OK) return hr;
            if (forward != desc->desc.desc_1_0.flags) {
                gdkhost_d3d12_versioned_root_signature_desc copy = *desc;
                copy.desc.desc_1_0.flags = forward;
                shr = (gdkhost_hresult)s->serialize_versioned(&copy, blob, error_blob);
            } else {
                shr = (gdkhost_hresult)s->serialize_versioned(desc, blob, error_blob);
            }
        } else {
            shr = (gdkhost_hresult)s->serialize_versioned(desc, blob, error_blob);
        }
        if (shr < 0 && !strict_rootsig()) {
            char line[320];
            const char* err = (error_blob && *error_blob)
                                  ? (const char*)gdkhost_d3d12_blob_data(*error_blob)
                                  : "";
            snprintf(line, sizeof line,
                     "standin: d3d12_xs.dll!D3D12SerializeVersionedRootSignature "
                     "failed 0x%08lX (ver=%u params=%u samplers=%u flags=0x%X err=%.120s) "
                     "-> empty root signature fallback",
                     (unsigned long)shr, desc->version,
                     desc->desc.desc_1_0.num_parameters,
                     desc->desc.desc_1_0.num_static_samplers,
                     desc->desc.desc_1_0.flags, err ? err : "");
            gdkhost_log(1, line);
            if (error_blob && *error_blob) {
                gdkhost_d3d12_release(*error_blob);
                *error_blob = NULL;
            }
            {
                gdkhost_d3d12_versioned_root_signature_desc empty_desc;
                memset(&empty_desc, 0, sizeof empty_desc);
                empty_desc.version = GDKHOST_D3D_ROOT_SIGNATURE_VERSION_1_1;
                shr = (gdkhost_hresult)s->serialize_versioned(&empty_desc, blob, error_blob);
            }
        }
        return shr;
    }
#endif
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_serialize_root_signature(
    const void* desc, int32_t version, void** blob, void** error_blob)
{
#if GDKHOST_ENABLE_HOST_BACKENDS
    d3d12_state* s;
    const gdkhost_d3d12_root_signature_desc* d =
        (const gdkhost_d3d12_root_signature_desc*)desc;
    uint32_t forward = 0;
    gdkhost_hresult hr;
#endif
    if (blob) *blob = NULL;
    if (error_blob) *error_blob = NULL;
    if (!desc || !blob) return GDKHOST_E_INVALIDARG;
#if !GDKHOST_ENABLE_HOST_BACKENDS
    (void)version;
    return GDKHOST_E_NOTIMPL;
#else
    s = d3d12_get();
    if (!s->module) return GDKHOST_E_HOST_MISSING;
    if (!s->serialize_root_signature) return GDKHOST_E_PROC_MISSING;
    hr = root_flags_policy("D3D12SerializeRootSignature", d->flags, &forward);
    if (hr != GDKHOST_S_OK) return hr;
    if (forward != d->flags) {
        gdkhost_d3d12_root_signature_desc copy = *d;
        copy.flags = forward;
        return (gdkhost_hresult)s->serialize_root_signature(&copy, version, blob,
                                                            error_blob);
    }
    return (gdkhost_hresult)s->serialize_root_signature(desc, version, blob,
                                                        error_blob);
#endif
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_create_device(
    void* adapter, int32_t minimum_feature_level, const gdkhost_guid* riid,
    void** device)
{
#if GDKHOST_ENABLE_HOST_BACKENDS
    d3d12_state* s = d3d12_get();
    if (!s->module) return GDKHOST_E_HOST_MISSING;
    if (!s->create_device) return GDKHOST_E_PROC_MISSING;
    if (!adapter) {
        const char* warp_env = getenv("GDKHOST_WARP");
        if (warp_env && warp_env[0] == '1') {
            HMODULE dxgi = LoadLibraryA("dxgi.dll");
            if (dxgi) {
                typedef HRESULT (WINAPI* fn_cf1)(const GUID*, void**);
                fn_cf1 cf1 = (fn_cf1)(void*)GetProcAddress(dxgi, "CreateDXGIFactory1");
                if (cf1) {
                    static const GUID iid_fac4 = {
                        0x1bc6ea02u, 0xef36u, 0x464fu, { 0xbfu, 0x0cu, 0x21u, 0xcau, 0x39u, 0xe5u, 0x16u, 0x8au }
                    };
                    static const GUID iid_adp = {
                        0x2411e7e1u, 0x12acu, 0x4ccfu, { 0xbdu, 0x14u, 0x97u, 0x98u, 0xe8u, 0x53u, 0x4du, 0xc0u }
                    };
                    void* fac = NULL;
                    void* warp = NULL;
                    if (SUCCEEDED(cf1(&iid_fac4, &fac)) && fac) {
                        typedef HRESULT (STDMETHODCALLTYPE* fn_enum_warp)(void*, const GUID*, void**);
                        typedef ULONG (STDMETHODCALLTYPE* fn_rel)(void*);
                        /* IDXGIFactory4::EnumWarpAdapter is vtable slot 27 */
                        if (SUCCEEDED(((fn_enum_warp)(*(void***)fac)[27])(fac, &iid_adp, &warp)) && warp) {
                            gdkhost_hresult hr = (gdkhost_hresult)s->create_device(
                                warp, minimum_feature_level, riid, device);
                            ((fn_rel)(*(void***)warp)[2])(warp);
                            ((fn_rel)(*(void***)fac)[2])(fac);
                            gdkhost_log(2, "d3d12_xs: created device on WARP adapter (GDKHOST_WARP=1)");
                            return hr;
                        }
                        ((fn_rel)(*(void***)fac)[2])(fac);
                    }
                }
            }
        }
    }
    return (gdkhost_hresult)s->create_device(adapter, minimum_feature_level,
                                             riid, device);
#else
    (void)adapter; (void)minimum_feature_level; (void)riid;
    if (device) *device = NULL;
    return GDKHOST_E_NOTIMPL;
#endif
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_get_debug_interface(
    const gdkhost_guid* riid, void** out)
{
    if (out) *out = NULL;
    if (!riid || !out) return GDKHOST_E_INVALIDARG;
#if GDKHOST_ENABLE_HOST_BACKENDS
    {
        d3d12_state* s = d3d12_get();
        if (!s->module) return GDKHOST_E_HOST_MISSING;
        if (!s->get_debug_interface) return GDKHOST_E_PROC_MISSING;
        return (gdkhost_hresult)s->get_debug_interface(riid, out);
    }
#else
    return GDKHOST_E_NOTIMPL;
#endif
}

void* gdkhost__d3d12_proc(const char* name)
{
    d3d12_state* s = d3d12_get();
    if (!s->module || !name) return NULL;
    return gdkhost__symbol(s->module, name);
}

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_create_root_signature_deserializer(
    const void* data, gdkhost_size size,
    const gdkhost_guid* riid, void** out)
{
#if GDKHOST_ENABLE_HOST_BACKENDS
    d3d12_state* s;
#endif

    if (out) *out = NULL;
    if (!data || size == 0 || !riid || !out) return GDKHOST_E_INVALIDARG;
#if !GDKHOST_ENABLE_HOST_BACKENDS
    return GDKHOST_E_NOTIMPL;
#else
    s = d3d12_get();
    if (!s->module) return GDKHOST_E_HOST_MISSING;
    if (!s->create_deserializer) return GDKHOST_E_PROC_MISSING;
    return (gdkhost_hresult)s->create_deserializer(data, size, riid, out);
#endif
}

/* ID3DBlob vtable: 0 QueryInterface, 1 AddRef, 2 Release,
 *                  3 GetBufferPointer, 4 GetBufferSize. */
typedef const void* (GDKHOST_CALL* fn_blob_get_data)(void*);
typedef gdkhost_size (GDKHOST_CALL* fn_blob_get_size)(void*);
typedef uint32_t (GDKHOST_CALL* fn_com_release)(void*);

const void* GDKHOST_CALL gdkhost_d3d12_blob_data(void* blob)
{
    void** vtbl;
    fn_blob_get_data fn;
    if (!blob) return NULL;
    vtbl = *(void***)blob;
    if (!vtbl || !vtbl[3]) return NULL;
    fn = (fn_blob_get_data)vtbl[3];
    return fn(blob);
}

gdkhost_size GDKHOST_CALL gdkhost_d3d12_blob_size(void* blob)
{
    void** vtbl;
    fn_blob_get_size fn;
    if (!blob) return 0;
    vtbl = *(void***)blob;
    if (!vtbl || !vtbl[4]) return 0;
    fn = (fn_blob_get_size)vtbl[4];
    return fn(blob);
}

/* ID3D12RootSignatureDeserializer vtable: 0..2 IUnknown, 3
 * GetRootSignatureDesc. */
typedef const void* (GDKHOST_CALL* fn_get_root_signature_desc)(void*);

gdkhost_hresult GDKHOST_CALL gdkhost_d3d12_deserializer_get_desc(
    void* deserializer, gdkhost_d3d12_root_signature_view* out)
{
    void** vtbl;
    fn_get_root_signature_desc fn;
    const gdkhost_d3d12_root_signature_desc* desc;

    if (!deserializer || !out) return GDKHOST_E_POINTER;
    vtbl = *(void***)deserializer;
    if (!vtbl || !vtbl[3]) return GDKHOST_E_NOINTERFACE;
    fn = (fn_get_root_signature_desc)vtbl[3];
    desc = (const gdkhost_d3d12_root_signature_desc*)fn(deserializer);
    if (!desc) return GDKHOST_E_FAIL;

    memset(out, 0, sizeof(*out));
    out->num_parameters = desc->num_parameters;
    out->num_static_samplers = desc->num_static_samplers;
    out->flags = desc->flags;
    return GDKHOST_S_OK;
}

void GDKHOST_CALL gdkhost_d3d12_release(void* com_object)
{
    void** vtbl;
    fn_com_release fn;
    if (!com_object) return;
    vtbl = *(void***)com_object;
    if (!vtbl || !vtbl[2]) return;
    fn = (fn_com_release)vtbl[2];
    (void)fn(com_object);
}
