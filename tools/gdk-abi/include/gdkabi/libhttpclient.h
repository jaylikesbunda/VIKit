/* gdkabi/libhttpclient.h -- libHttpClient.GDK.dll replacement seam.
 *
 * libHttpClient is open source (MIT): https://github.com/microsoft/libHttpClient
 * The .GDK build is the same code compiled for GDK, and this package's 2.0
 * build is a pure WinHTTP provider (the libcurl backend was removed).
 *
 * Consequence: DO NOT STUB THE HTTP PATH.  Build upstream for the target and
 * call it.  Declaring 129 prototypes by hand would be an ABI hazard; the only
 * prototypes reproduced here are the lifecycle functions, which are stable and
 * whose shapes are public.
 *
 * What *is* safe to stub (and is stubbed by this layer):
 *   - HCTrace* diagnostics,
 *   - HCMock* test doubles (never present in retail use),
 *   - HCSetGlobalProxy (a hint).
 */
#ifndef GDKABI_LIBHTTPCLIENT_H
#define GDKABI_LIBHTTPCLIENT_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Opaque; the real HCSettings layout is defined by upstream headers. */
typedef struct gdkabi_HCSettings gdkabi_HCSettings;

/* Pass NULL for defaults.  Forward to upstream HCInitialize when linked. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_hc_initialize(
    const gdkabi_HCSettings* settings);
GDKABI_API void GDKABI_CALL gdkabi_hc_cleanup(void);
GDKABI_API gdkabi_bool GDKABI_CALL gdkabi_hc_is_initialized(void);
GDKABI_API const char* GDKABI_CALL gdkabi_hc_get_lib_version(void);

/* Diagnostics: no-op unless a log callback is installed. */
typedef void (GDKABI_CALL *gdkabi_hc_trace_fn)(const char* area, const char* message);
GDKABI_API void GDKABI_CALL gdkabi_hc_set_trace_callback(gdkabi_hc_trace_fn fn);

/* Returns 0: this layer intentionally contains no HTTP implementation.
 * A port reports its upstream-libHttpClient export count here for auditing. */
GDKABI_API uint32_t GDKABI_CALL gdkabi_hc_export_count(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_LIBHTTPCLIENT_H */
