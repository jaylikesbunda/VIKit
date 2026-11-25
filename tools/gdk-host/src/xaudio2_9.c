/* xaudio2_9.c -- ordinal-1 forwarder for XAudio2_9.dll.
 *
 * Bink2Scarlett imports XAudio2_9.dll by ordinal 1.  On the Windows 11 26H2
 * system module, ordinal 1 resolves to XAudio2Create (RVA 0x125e0), which is
 * the same RVA as ordinal 8 (XAudio2CreateV2_9).  Resolve the ordinal, verify
 * the named export, and forward.
 */
#include "internal.h"

typedef long (GDKHOST_CALL* fn_xaudio2_create)(void**, uint32_t, uint32_t);
typedef uint32_t (GDKHOST_CALL* fn_com_release)(void*);

typedef struct xaudio_state {
    void* module;
    void* ordinal1;
    void* named_create;
    uint32_t attempted;
    const char* ordinal1_name;
} xaudio_state;

static INIT_ONCE g_xaudio_once = INIT_ONCE_STATIC_INIT;
static xaudio_state g_xaudio;

static BOOL CALLBACK xaudio_init(PINIT_ONCE once, PVOID parameter, PVOID* context)
{
    (void)once;
    (void)parameter;
    (void)context;

    g_xaudio.attempted = 1;
    g_xaudio.ordinal1_name = "unknown";

#if GDKHOST_ENABLE_HOST_BACKENDS
    g_xaudio.module = gdkhost__load_system(L"XAudio2_9.dll");
    if (!g_xaudio.module) {
        gdkhost_log(1, "XAudio2_9.dll not found in System32");
        return TRUE;
    }
    g_xaudio.ordinal1 = gdkhost__symbol_ordinal(g_xaudio.module, 1);
    g_xaudio.named_create = gdkhost__symbol(g_xaudio.module, "XAudio2Create");
    if (g_xaudio.ordinal1 && g_xaudio.named_create &&
        g_xaudio.ordinal1 == g_xaudio.named_create) {
        g_xaudio.ordinal1_name = "XAudio2Create";
        gdkhost_log(2, "XAudio2_9 ordinal 1 verified as XAudio2Create");
    } else if (g_xaudio.ordinal1) {
        g_xaudio.ordinal1_name = "unnamed-or-different";
        gdkhost_log(1, "XAudio2_9 ordinal 1 does not match named "
                       "XAudio2Create; forwarding by ordinal anyway");
    } else {
        gdkhost_log(1, "XAudio2_9 ordinal 1 not resolvable");
    }
#else
    gdkhost_log(2, "XAudio2 forwarding disabled by "
                   "GDKHOST_ENABLE_HOST_BACKENDS=0");
#endif
    return TRUE;
}

static xaudio_state* xaudio_get(void)
{
    InitOnceExecuteOnce(&g_xaudio_once, xaudio_init, NULL, NULL);
    return &g_xaudio;
}

gdkhost_bool GDKHOST_CALL gdkhost_xaudio2_available(void)
{
    xaudio_state* s = xaudio_get();
    return (s->module && s->ordinal1) ? GDKHOST_TRUE : GDKHOST_FALSE;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_get_info(
    gdkhost_xaudio2_info* info)
{
    xaudio_state* s;

    if (!info) return GDKHOST_E_POINTER;
    if (info->struct_size != 0 && info->struct_size < sizeof(*info))
        return GDKHOST_E_INVALIDARG;
    if (info->version != 0 && info->version != GDKHOST_XAUDIO2_INFO_VERSION)
        return GDKHOST_E_INVALIDARG;

    s = xaudio_get();
    memset(info, 0, sizeof(*info));
    info->struct_size = (uint32_t)sizeof(*info);
    info->version = GDKHOST_XAUDIO2_INFO_VERSION;
    info->module_loaded = s->module ? 1u : 0u;
    info->ordinal1_resolved = s->ordinal1 ? 1u : 0u;
    info->named_create_resolved = s->named_create ? 1u : 0u;
    info->ordinal1_matches_named =
        (s->ordinal1 && s->named_create && s->ordinal1 == s->named_create)
            ? 1u : 0u;
    info->ordinal1_name = s->ordinal1_name;
    return GDKHOST_S_OK;
}

void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal1(void)
{
    return xaudio_get()->ordinal1;
}

void* GDKHOST_CALL gdkhost_xaudio2_resolve_named(const char* name)
{
    xaudio_state* s = xaudio_get();
    if (!s->module || !name) return NULL;
    return gdkhost__symbol(s->module, name);
}

gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_create(
    gdkhost_IXAudio2** out, uint32_t flags, uint32_t processor)
{
#if GDKHOST_ENABLE_HOST_BACKENDS
    xaudio_state* s;
    fn_xaudio2_create fn;
#endif

    if (out) *out = NULL;
    if (!out) return GDKHOST_E_INVALIDARG;
#if !GDKHOST_ENABLE_HOST_BACKENDS
    (void)flags;
    (void)processor;
    return GDKHOST_E_NOTIMPL;
#else
    s = xaudio_get();
    if (!s->module) return GDKHOST_E_HOST_MISSING;
    if (!s->ordinal1) return GDKHOST_E_PROC_MISSING;
    fn = (fn_xaudio2_create)s->ordinal1;
    return (gdkhost_hresult)fn((void**)out, flags, processor);
#endif
}

void GDKHOST_CALL gdkhost_xaudio2_release(gdkhost_IXAudio2* engine)
{
    void** vtbl;
    fn_com_release fn;

    if (!engine) return;
    vtbl = *(void***)engine;
    if (!vtbl || !vtbl[2]) return;
    fn = (fn_com_release)vtbl[2];
    (void)fn(engine);
}

/* ------------------------------------------------------------------ */
/* ordinals 2/4/5/6 (Psychonauts 2 testbed; see gdkhost/xbox_standins.h) */
/* ------------------------------------------------------------------ */
#include "gdkhost/xbox_standins.h"

typedef struct xaudio_ordinal_map {
    unsigned ordinal;
    const char* expected;
} xaudio_ordinal_map;

/* Local System32 xaudio2_9.dll ordinal table (pefile listing kept in
 * <testbed>\psychonauts2\evidence\xaudio2_9-ordinals.txt). */
static const xaudio_ordinal_map k_xaudio_ordinals[] = {
    { 2, "CreateAudioReverb" },
    { 4, "CreateFX" },
    { 5, "X3DAudioCalculate" },
    { 6, "X3DAudioInitialize" },
};

static const char* xaudio_expected(unsigned ordinal)
{
    size_t i;
    for (i = 0; i < GDKHOST_COUNTOF(k_xaudio_ordinals); i++)
        if (k_xaudio_ordinals[i].ordinal == ordinal) return k_xaudio_ordinals[i].expected;
    return NULL;
}

/* Returns the ordinal's export only when it is the same address as the
 * expected named export on this host. */
static void* xaudio_resolve_checked(unsigned ordinal)
{
#if GDKHOST_ENABLE_HOST_BACKENDS
    xaudio_state* s = xaudio_get();
    const char* name = xaudio_expected(ordinal);
    void* by_ordinal;
    void* by_name;
    char line[256];
    if (!s->module || !name) return NULL;
    by_ordinal = gdkhost__symbol_ordinal(s->module, ordinal);
    by_name = gdkhost__symbol(s->module, name);
    if (!by_ordinal || by_ordinal != by_name) {
        snprintf(line, sizeof line,
                 "standin: XAudio2_9.dll!#%u does not resolve to %s on this host; "
                 "left unbound", ordinal, name);
        gdkhost_log(1, line);
        return NULL;
    }
    return by_ordinal;
#else
    (void)ordinal;
    (void)xaudio_expected;
    return NULL;
#endif
}

void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal2(void) { return xaudio_resolve_checked(2); }
void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal4(void) { return xaudio_resolve_checked(4); }
void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal5(void) { return xaudio_resolve_checked(5); }
void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal6(void) { return xaudio_resolve_checked(6); }

const char* GDKHOST_CALL gdkhost_xaudio2_ordinal_name(unsigned ordinal)
{
    if (ordinal == 1) return xaudio_get()->ordinal1 ? xaudio_get()->ordinal1_name : "";
    return xaudio_resolve_checked(ordinal) ? xaudio_expected(ordinal) : "";
}
