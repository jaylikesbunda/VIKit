/* xaudio2_9_stub.c -- forwards to the host XAudio2_9.dll.
 *
 * Bink2Scarlett imports this module by ORDINAL 1, so the resolver must use
 * GetProcAddress(h, MAKEINTRESOURCE(1)) rather than a name.
 */
#include "gdkabi_internal.h"

static void* g_xaudio = NULL;
static int   g_xaudio_tried = 0;

static void* xaudio_module(void)
{
    if (!g_xaudio && !g_xaudio_tried) {
        g_xaudio_tried = 1;
        g_xaudio = gdkabi_host_load("XAudio2_9.dll");
        if (g_xaudio) gdkabi_log(2, "XAudio2_9.dll resolved");
        else gdkabi_log(1, "XAudio2_9.dll not available");
    }
    return g_xaudio;
}

void* GDKABI_CALL gdkabi_xaudio2_resolve_ordinal1(void)
{
    void* m = xaudio_module();
    return m ? gdkabi_host_symbol_ordinal(m, 1) : NULL;
}

gdkabi_bool GDKABI_CALL gdkabi_xaudio2_available(void)
{
    return gdkabi_xaudio2_resolve_ordinal1() ? 1 : 0;
}

#if GDKABI_ENABLE_HOST_BACKENDS

typedef long (GDKABI_CALL *fn_xaudio2_create)(void**, unsigned, unsigned);

gdkabi_hresult GDKABI_CALL gdkabi_xaudio2_create(gdkabi_IXAudio2** out,
                                                 uint32_t flags,
                                                 uint32_t processor)
{
    fn_xaudio2_create fn = (fn_xaudio2_create)gdkabi_xaudio2_resolve_ordinal1();
    if (!fn) return GDKABI_E_NOTIMPL;
    return (gdkabi_hresult)fn((void**)out, flags, processor);
}

#else

gdkabi_hresult GDKABI_CALL gdkabi_xaudio2_create(gdkabi_IXAudio2** out,
                                                 uint32_t flags,
                                                 uint32_t processor)
{
    (void)out; (void)flags; (void)processor;
    GDKABI_NOT_IMPLEMENTED("XAudio2Create "
                           "(build with GDKABI_ENABLE_HOST_BACKENDS=1)");
    return GDKABI_E_NOTIMPL;
}

#endif

void GDKABI_CALL gdkabi_xaudio2_release(gdkabi_IXAudio2* engine)
{
    gdkabi_com_release(engine);
}
