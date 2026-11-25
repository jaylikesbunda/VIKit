/* gdkabi/xgameruntime.h -- XGameRuntime / GDK gaming surface.
 *
 * Two very different things live behind this name:
 *
 *   (a) Process/runtime plumbing that a port must implement itself
 *       (init/teardown, content mount, title identity, telemetry, error report).
 *   (b) Xbox Live identity, tokens and Store entitlements.  These are the
 *       authentication / licensing boundary.  They are declared here so the
 *       surface is documented, but every implementation in this stub layer
 *       returns GDKABI_E_BOUNDARY and never fakes success.
 *
 * On PC, XGameRuntime.dll exports only ApiImpl* thunks; the public surface is
 * reached through api-ms-win-gaming-* contracts and the GDK import libraries.
 * The exact import shape of this title is unknown because its EXE is absent,
 * so everything here is labelled inferred in maps/gdk-abi.csv.
 */
#ifndef GDKABI_XGAMERUNTIME_H
#define GDKABI_XGAMERUNTIME_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct gdkabi_XAsyncBlock  gdkabi_XAsyncBlock;
typedef struct gdkabi_XUserHandle  gdkabi_XUserHandle;
typedef struct gdkabi_XPackageMountHandle gdkabi_XPackageMountHandle;

/* ------------------------------------------------------------------ */
/* (a) runtime plumbing -- implemented by the port                    */
/* ------------------------------------------------------------------ */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xgame_runtime_initialize(void);
GDKABI_API void           GDKABI_CALL gdkabi_xgame_runtime_uninitialize(void);
GDKABI_API gdkabi_bool    GDKABI_CALL gdkabi_xgame_runtime_is_initialized(void);

/* Returns the configured port title id, or 0 when unset.  Never returns the
 * retail TitleId 0x7952987A unless the port explicitly configures it, so a
 * port cannot be mistaken for the licensed product by a service. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xgame_get_xbox_title_id(uint32_t* titleId);

/* Content root used by the port's own VFS.  Set before mounting. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xgame_set_content_root(const char* path);
GDKABI_API const char*    GDKABI_CALL gdkabi_xgame_get_content_root(void);

/* Own-content mount only.  Mounting a retail encrypted package is refused. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xpackage_mount(
    const char* package_identifier, gdkabi_XPackageMountHandle** out);
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xpackage_get_mount_path(
    gdkabi_XPackageMountHandle* mount, gdkabi_size size, char* path,
    gdkabi_size* used);
GDKABI_API void GDKABI_CALL gdkabi_xpackage_unmount(gdkabi_XPackageMountHandle* mount);

/* Telemetry / analytics / error reporting: safe no-ops in the stub layer. */
GDKABI_API void GDKABI_CALL gdkabi_xgame_telemetry_event(
    const char* name, const char* json_payload);
GDKABI_API void GDKABI_CALL gdkabi_xgame_error_report(gdkabi_hresult hr,
                                                      const char* context);

/* ------------------------------------------------------------------ */
/* (b) identity / entitlement -- BOUNDARY, always fails closed         */
/* ------------------------------------------------------------------ */
/* Sign-in.  A port substitutes its own local profile system; it must not
 * synthesise an Xbox user. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xuser_add_async(
    uint32_t options, gdkabi_XAsyncBlock* async);

/* Xbox Live token + signature.  Never implement. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xuser_get_token_and_signature_async(
    gdkabi_XUserHandle* user, const char* method, const char* url,
    const char* headers, uint32_t body_size, const void* body,
    gdkabi_XAsyncBlock* async);

/* Store entitlement queries (XStore*).  Never implement. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xstore_query_entitlement(
    const char* product_id, gdkabi_XAsyncBlock* async);

/* Cloud saves (XGameSave*).  Never implement cloud sync. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xgamesave_initialize(
    const char* configuration_id, gdkabi_XAsyncBlock* async);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_XGAMERUNTIME_H */
