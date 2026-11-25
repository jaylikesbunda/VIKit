/* substitute_seams.c -- binding points for the components that must NOT be
 * reimplemented: libcurl (XCurl), upstream libHttpClient, AMD FidelityFX and
 * RAD Bink2.
 *
 * Each seam stores a provider vtable supplied by the port.  The stub layer owns
 * no protocol stack, no codec and no upscaler.
 */
#include "gdkabi_internal.h"

/* ------------------------------------------------------------------ */
/* XCurl / libcurl                                                    */
/* ------------------------------------------------------------------ */
static gdkabi_xcurl_vtable g_xcurl;

gdkabi_hresult GDKABI_CALL gdkabi_xcurl_install(const gdkabi_xcurl_vtable* vt)
{
    if (vt) g_xcurl = *vt;
    else memset(&g_xcurl, 0, sizeof g_xcurl);
    return GDKABI_S_OK;
}

gdkabi_bool GDKABI_CALL gdkabi_xcurl_available(void)
{
    return g_xcurl.global_init ? 1 : 0;
}

void GDKABI_CALL gdkabi_xcurl_set_request_limit(int32_t limit)
{
    if (g_xcurl.set_request_limit) g_xcurl.set_request_limit(limit);
}

gdkabi_hresult GDKABI_CALL gdkabi_xcurl_suspend(void)
{
    return g_xcurl.suspend ? g_xcurl.suspend() : GDKABI_S_OK;
}

gdkabi_hresult GDKABI_CALL gdkabi_xcurl_resume(void)
{
    return g_xcurl.resume ? g_xcurl.resume() : GDKABI_S_OK;
}

/* ------------------------------------------------------------------ */
/* libHttpClient                                                      */
/* ------------------------------------------------------------------ */
static gdkabi_hc_trace_fn g_hc_trace;

gdkabi_hresult GDKABI_CALL gdkabi_hc_initialize(const gdkabi_HCSettings* settings)
{
    (void)settings;
    /* The port links upstream libHttpClient; this function only records that a
     * trace sink is available.  It never pretends HTTP is ready. */
    return gdkabi_hc_is_initialized() ? GDKABI_S_OK : GDKABI_E_NOTIMPL;
}

void GDKABI_CALL gdkabi_hc_cleanup(void) { }

gdkabi_bool GDKABI_CALL gdkabi_hc_is_initialized(void)
{
    /* No HTTP implementation is present in this layer by design. */
    return 0;
}

const char* GDKABI_CALL gdkabi_hc_get_lib_version(void)
{
    return "not-linked";
}

void GDKABI_CALL gdkabi_hc_set_trace_callback(gdkabi_hc_trace_fn fn)
{
    g_hc_trace = fn;
    (void)g_hc_trace;
}

uint32_t GDKABI_CALL gdkabi_hc_export_count(void)
{
    return 0;
}

/* ------------------------------------------------------------------ */
/* FidelityFX                                                         */
/* ------------------------------------------------------------------ */
static gdkabi_ffx_vtable g_ffx;

gdkabi_hresult GDKABI_CALL gdkabi_ffx_install(const gdkabi_ffx_vtable* vt)
{
    if (vt) g_ffx = *vt;
    else memset(&g_ffx, 0, sizeof g_ffx);
    return GDKABI_S_OK;
}

gdkabi_bool GDKABI_CALL gdkabi_ffx_available(void)
{
    return g_ffx.create_context ? 1 : 0;
}

/* ------------------------------------------------------------------ */
/* Bink2                                                              */
/* ------------------------------------------------------------------ */
static gdkabi_bink_provider g_bink;

gdkabi_hresult GDKABI_CALL gdkabi_bink_install(const gdkabi_bink_provider* p)
{
    if (p) g_bink = *p;
    else memset(&g_bink, 0, sizeof g_bink);
    return GDKABI_S_OK;
}

gdkabi_bool GDKABI_CALL gdkabi_bink_available(void)
{
    return g_bink.open ? 1 : 0;
}
