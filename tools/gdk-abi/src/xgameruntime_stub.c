/* xgameruntime_stub.c -- port-owned GDK runtime plumbing + fail-closed identity.
 *
 * Implemented : init/teardown, title id config, content root, own-content mount,
 *               telemetry no-op, local error report.
 * Refused     : sign-in, Live tokens, Store entitlements, cloud saves.
 */
#include "gdkabi_internal.h"

#include <stdlib.h>

static int g_initialized = 0;
static char g_content_root[512];

struct gdkabi_XPackageMountHandle {
    char root[512];
    char identifier[128];
};

gdkabi_hresult GDKABI_CALL gdkabi_xgame_runtime_initialize(void)
{
    if (g_initialized) return GDKABI_S_OK;
    g_initialized = 1;
    gdkabi_log(2, "GDK runtime (port-owned stub) initialised");
    return GDKABI_S_OK;
}

void GDKABI_CALL gdkabi_xgame_runtime_uninitialize(void)
{
    g_initialized = 0;
    gdkabi_log(2, "GDK runtime (port-owned stub) uninitialised");
}

gdkabi_bool GDKABI_CALL gdkabi_xgame_runtime_is_initialized(void)
{
    return g_initialized ? 1 : 0;
}

gdkabi_hresult GDKABI_CALL gdkabi_xgame_get_xbox_title_id(uint32_t* titleId)
{
    const char* env;
    if (!titleId) return GDKABI_E_POINTER;
    env = getenv("GDKABI_TITLE_ID");
    *titleId = env ? (uint32_t)strtoul(env, NULL, 0) : 0u;
    /* Deliberately does NOT default to the retail TitleId 0x7952987A. */
    return GDKABI_S_OK;
}

gdkabi_hresult GDKABI_CALL gdkabi_xgame_set_content_root(const char* path)
{
    size_t n;
    if (!path) return GDKABI_E_POINTER;
    n = strlen(path);
    if (n >= sizeof g_content_root) return GDKABI_E_INVALIDARG;
    memcpy(g_content_root, path, n + 1);
    gdkabi_log(2, "content root set");
    return GDKABI_S_OK;
}

const char* GDKABI_CALL gdkabi_xgame_get_content_root(void)
{
    return g_content_root[0] ? g_content_root : NULL;
}

gdkabi_hresult GDKABI_CALL gdkabi_xpackage_mount(
    const char* package_identifier, gdkabi_XPackageMountHandle** out)
{
    gdkabi_XPackageMountHandle* h;
    if (!out) return GDKABI_E_POINTER;
    *out = NULL;
    if (!package_identifier) return GDKABI_E_INVALIDARG;
    if (!g_content_root[0]) {
        gdkabi_log(1, "package mount requires a content root");
        return GDKABI_E_FAIL;
    }
    h = (gdkabi_XPackageMountHandle*)calloc(1, sizeof *h);
    if (!h) return GDKABI_E_OUTOFMEMORY;
    memcpy(h->root, g_content_root, strlen(g_content_root) + 1);
    strncpy(h->identifier, package_identifier, sizeof h->identifier - 1);
    *out = h;
    return GDKABI_S_OK;
}

gdkabi_hresult GDKABI_CALL gdkabi_xpackage_get_mount_path(
    gdkabi_XPackageMountHandle* mount, gdkabi_size size, char* path,
    gdkabi_size* used)
{
    size_t n;
    if (!mount || !path || !used) return GDKABI_E_POINTER;
    n = strlen(mount->root);
    if (size < n + 1) return GDKABI_E_INVALIDARG;
    memcpy(path, mount->root, n + 1);
    *used = n;
    return GDKABI_S_OK;
}

void GDKABI_CALL gdkabi_xpackage_unmount(gdkabi_XPackageMountHandle* mount)
{
    free(mount);
}

void GDKABI_CALL gdkabi_xgame_telemetry_event(const char* name,
                                              const char* json_payload)
{
    (void)json_payload;
    gdkabi_log(3, name ? name : "(null telemetry event)");
}

void GDKABI_CALL gdkabi_xgame_error_report(gdkabi_hresult hr, const char* context)
{
    char buf[256];
    (void)snprintf(buf, sizeof buf, "error report hr=0x%08X context=%s",
                   (unsigned)hr, context ? context : "");
    gdkabi_log(0, buf);
}

/* ---------------- identity / entitlement: fail closed ---------------- */

gdkabi_hresult GDKABI_CALL gdkabi_xuser_add_async(uint32_t options,
                                                  gdkabi_XAsyncBlock* async)
{
    (void)options; (void)async;
    GDKABI_REFUSE("XUserAddAsync (Xbox identity)");
    return GDKABI_E_BOUNDARY;
}

gdkabi_hresult GDKABI_CALL gdkabi_xuser_get_token_and_signature_async(
    gdkabi_XUserHandle* user, const char* method, const char* url,
    const char* headers, uint32_t body_size, const void* body,
    gdkabi_XAsyncBlock* async)
{
    (void)user; (void)method; (void)url; (void)headers; (void)body_size;
    (void)body; (void)async;
    GDKABI_REFUSE("XUserGetTokenAndSignatureAsync (Live auth)");
    return GDKABI_E_BOUNDARY;
}

gdkabi_hresult GDKABI_CALL gdkabi_xstore_query_entitlement(
    const char* product_id, gdkabi_XAsyncBlock* async)
{
    (void)product_id; (void)async;
    GDKABI_REFUSE("XStore entitlement query");
    return GDKABI_E_BOUNDARY;
}

gdkabi_hresult GDKABI_CALL gdkabi_xgamesave_initialize(
    const char* configuration_id, gdkabi_XAsyncBlock* async)
{
    (void)configuration_id; (void)async;
    GDKABI_REFUSE("XGameSave cloud initialisation");
    return GDKABI_E_BOUNDARY;
}
