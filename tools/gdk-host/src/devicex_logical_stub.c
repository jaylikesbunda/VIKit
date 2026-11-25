/* devicex_logical_stub.c -- closed-form fallback for the devicex-proxy
 * logical-HLSL binder.
 *
 * tools/devicex-proxy/src/devicex_proxy.c references the logical binder under
 * DEVICEX_HAVE_LOGICAL (its struct fields and three entry points).  gdk-host
 * and the guest-loader compile the proxy source unmodified, but neither one
 * needs the binder: a logical-HLSL module is a devicex-proxy feature, and the
 * proxy already refuses a logical PSO cleanly when the binder cannot be
 * created.  This translation unit supplies the three symbols with a
 * fail-closed implementation so the proxy links without pulling in
 * devicex_logical.cpp (which also needs a private queue/descriptor-heap
 * feature gdk-host does not use).
 *
 * Build with -DDEVICEX_LOGICAL_STUB=1.  Without that macro the file is empty,
 * so a build that does link the real devicex_logical.cpp never sees duplicate
 * symbols.  Nothing here changes a devicex-proxy source file.
 */
#ifdef DEVICEX_LOGICAL_STUB

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

#include "devicex/devicex_logical.h"

HRESULT devicex_logical_create(void* device, const devicex_logical_desc* desc,
                               devicex_logical_binder** out)
{
    (void)device;
    (void)desc;
    if (out) *out = NULL;
    /* The proxy logs this once and refuses a logical PSO with E_NOTIMPL; it
     * never guesses a root signature or a descriptor table. */
    return E_NOTIMPL;
}

void devicex_logical_destroy(devicex_logical_binder* binder)
{
    (void)binder;
}

void* devicex_logical_root_signature(devicex_logical_binder* binder)
{
    (void)binder;
    return NULL;
}

#endif /* DEVICEX_LOGICAL_STUB */
