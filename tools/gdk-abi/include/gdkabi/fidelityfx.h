/* gdkabi/fidelityfx.h -- AMD FidelityFX seam.
 *
 * The shipped modules are Xbox builds (d3d12_xs + xmem, Scarlett shader blobs).
 * AMD publishes a PC FidelityFX SDK from source; use it.  This header only
 * declares the five exported entry points as an opaque seam so a port can route
 * "upscaler present / absent" without depending on a particular SDK version.
 *
 * IMPORTANT: FfxCreateContextDescription and related structs change between
 * SDK versions.  These signatures are deliberately void*-typed.  For real use,
 * include AMD's headers and adapt at the call site.
 */
#ifndef GDKABI_FIDELITYFX_H
#define GDKABI_FIDELITYFX_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef int32_t gdkabi_ffx_error_code;
#define GDKABI_FFX_OK 0

typedef struct gdkabi_ffx_context gdkabi_ffx_context;

typedef struct gdkabi_ffx_vtable {
    gdkabi_ffx_error_code (GDKABI_CALL *create_context)(
        void* backend_interface, const void* desc, gdkabi_ffx_context** out);
    gdkabi_ffx_error_code (GDKABI_CALL *destroy_context)(gdkabi_ffx_context* ctx);
    gdkabi_ffx_error_code (GDKABI_CALL *configure)(gdkabi_ffx_context* ctx,
                                                   const void* desc);
    gdkabi_ffx_error_code (GDKABI_CALL *query)(gdkabi_ffx_context* ctx, void* desc);
    gdkabi_ffx_error_code (GDKABI_CALL *dispatch)(gdkabi_ffx_context* ctx,
                                                  const void* desc);
} gdkabi_ffx_vtable;

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_ffx_install(
    const gdkabi_ffx_vtable* vtable);

/* 1 when a provider is installed.  The stub layer itself never upscales. */
GDKABI_API gdkabi_bool GDKABI_CALL gdkabi_ffx_available(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_FIDELITYFX_H */
