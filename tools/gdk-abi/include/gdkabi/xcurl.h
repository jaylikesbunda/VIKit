/* gdkabi/xcurl.h -- XCurl.dll replacement seam.
 *
 * XCurl exports 61 symbols; 57 are standard libcurl C API names, 4 are
 * GDK-only global controls:
 *
 *     xcurl_global_init_mem, xcurl_global_resume,
 *     xcurl_global_set_request_limit, xcurl_global_suspend
 *
 * Because the libcurl names are identical and the ABI is libcurl's public ABI,
 * the correct strategy is to LINK LIBCURL -- not to reimplement the protocol
 * stack.  This header therefore does not redeclare libcurl: include the real
 * <curl/curl.h> from a maintained libcurl build.
 *
 * The four xcurl_* extensions are advisory scheduling knobs; a port may map
 * them onto its HTTP layer's concurrency limit.
 */
#ifndef GDKABI_XCURL_H
#define GDKABI_XCURL_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Install the port's libcurl-backed implementation.  The vtable is the port's
 * own; this is not an ABI of XCurl.dll.  Passing NULL uninstalls. */
typedef struct gdkabi_xcurl_vtable {
    /* Called for curl_global_init / curl_global_cleanup. */
    gdkabi_hresult (GDKABI_CALL *global_init)(long flags);
    void           (GDKABI_CALL *global_cleanup)(void);
    /* Advisory: maximum simultaneous transfers; <0 means unlimited. */
    void           (GDKABI_CALL *set_request_limit)(int32_t limit);
    /* Advisory: pause/resume new request admission. */
    gdkabi_hresult (GDKABI_CALL *suspend)(void);
    gdkabi_hresult (GDKABI_CALL *resume)(void);
} gdkabi_xcurl_vtable;

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xcurl_install(
    const gdkabi_xcurl_vtable* vtable);

GDKABI_API gdkabi_bool GDKABI_CALL gdkabi_xcurl_available(void);

/* GDK extension semantics (safe to no-op). */
GDKABI_API void GDKABI_CALL gdkabi_xcurl_set_request_limit(int32_t limit);
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xcurl_suspend(void);
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xcurl_resume(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_XCURL_H */
