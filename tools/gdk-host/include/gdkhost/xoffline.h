/* gdkhost/xoffline.h -- explicit offline-only policy for local startup probes.
 *
 * A port must not silently present itself as signed in, licensed or online.
 * This module gates the four startup probes named in the runtime review:
 *
 *   XUserAddAsync (default user)          -> synthetic local profile
 *   XSystemGetDeviceType                  -> Pc (host truth)
 *   XGameSaveInitializeProviderAsync      -> local save provider
 *   XStoreCreateContext                   -> never a Store context
 *
 * The synthetic paths are OFF by default.  They are enabled only by an
 * explicit CLI flag (`--offline`) or GDKHOST_OFFLINE=1, and every gated call
 * is logged.  With the policy off, the probes fail closed with E_ACCESSDENIED.
 *
 * XStoreCreateContext always fails closed: in offline mode it returns
 * GDKHOST_E_OFFLINE (ERROR_NOT_SUPPORTED); otherwise E_ACCESSDENIED.  No
 * entitlement, licence or Live identity is ever fabricated.
 */
#ifndef GDKHOST_XOFFLINE_H
#define GDKHOST_XOFFLINE_H

#include "types.h"
#include "xtaskqueue.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ERROR_NOT_SUPPORTED: a clean "this service is offline" HRESULT. */
#define GDKHOST_E_OFFLINE ((gdkhost_hresult)0x80070032)
/* E_ACCESSDENIED: the policy is off, so the probe fails closed. */
#define GDKHOST_E_ACCESSDENIED ((gdkhost_hresult)0x80070005)

/* XSystemDeviceType public enum value for a PC. */
#define GDKHOST_XSYSTEM_DEVICE_TYPE_PC 1u

/* Enable/disable the policy explicitly.  Logs the transition. */
GDKHOST_API void GDKHOST_CALL gdkhost_offline_set_enabled(int enabled);
GDKHOST_API int GDKHOST_CALL gdkhost_offline_get_enabled(void);
GDKHOST_API void GDKHOST_CALL gdkhost_offline_reset(void);

/* Recognise --offline, --online and --offline=0/1.  Returns 1 when a flag
 * was applied, 0 when none matched. */
GDKHOST_API int GDKHOST_CALL gdkhost_offline_parse_cli(
    int argc, const char* const* argv);

/* XUserAddAsync(XUserAddOptions, XAsyncBlock*) and XUserAddResult.  The
 * result is a process-lifetime synthetic local profile, never an Xbox
 * identity. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xuser_add_async(
    uint32_t options, gdkhost_xasync_block* async_block);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xuser_add_result(
    gdkhost_xasync_block* async_block, void** user);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xuser_close_handle(
    void* user);

/* XSystemGetDeviceType() -- returns GDKHOST_XSYSTEM_DEVICE_TYPE_PC (host). */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_xsystem_get_device_type(void);

/* ------------------------------------------------------------------ */
/* XNetworking: instant, local, offline answer                        */
/* ------------------------------------------------------------------ */
/* XNetworkingGetConnectivityHint is documented as a local query that returns
 * quickly, but the documented wait pattern is "if !networkInitialized, wait
 * for the changed callback (INFINITE)".  A host that reports
 * networkInitialized = false therefore hangs a title before the menu.  This
 * host reports networkInitialized = true and connectivityLevel = None, so a
 * title takes its offline path immediately and never waits for a network
 * that does not exist.  No socket, WinHTTP or service is touched.
 *
 * SOURCED: learn.microsoft.com XNetworkingGetConnectivityHint
 *   HRESULT(XNetworkingConnectivityHint*); public struct is 16 bytes:
 *   two uint32 enum fields, uint32 ianaInterfaceType, four bools.
 * SOURCED: XNetworkingConnectivityLevelHint values Unknown=0, None=1,
 *   LocalAccess=2, InternetAccess=3, ConstrainedInternetAccess=4;
 *   XNetworkingConnectivityCostHint Unknown=0, Unrestricted=1, Fixed=2,
 *   Variable=3. */
#define GDKHOST_XNETWORK_CONNECTIVITY_UNKNOWN     0u
#define GDKHOST_XNETWORK_CONNECTIVITY_NONE        1u
#define GDKHOST_XNETWORK_CONNECTIVITY_LOCAL       2u
#define GDKHOST_XNETWORK_CONNECTIVITY_INTERNET    3u
#define GDKHOST_XNETWORK_CONNECTIVITY_CONSTRAINED 4u
#define GDKHOST_XNETWORK_COST_UNKNOWN             0u
#define GDKHOST_XNETWORK_COST_UNRESTRICTED        1u
#define GDKHOST_XNETWORK_COST_FIXED               2u
#define GDKHOST_XNETWORK_COST_VARIABLE            3u

typedef struct gdkhost_xnetworking_connectivity_hint {
    uint32_t connectivity_level;      /* +0x00 XNetworkingConnectivityLevelHint */
    uint32_t connectivity_cost;       /* +0x04 XNetworkingConnectivityCostHint */
    uint32_t iana_interface_type;     /* +0x08 IANA NDIS interface type */
    uint8_t  network_initialized;     /* +0x0C */
    uint8_t  approaching_data_limit;  /* +0x0D */
    uint8_t  over_data_limit;         /* +0x0E */
    uint8_t  roaming;                 /* +0x0F */
} gdkhost_xnetworking_connectivity_hint;

/* void XNetworkingConnectivityHintChangedCallback(void* context,
 *     const XNetworkingConnectivityHint* hint) */
typedef void (GDKHOST_CALL* gdkhost_xnetworking_hint_callback)(
    void* context, const gdkhost_xnetworking_connectivity_hint* hint);

/* HRESULT XNetworkingGetConnectivityHint(XNetworkingConnectivityHint*).
 * Writes exactly 16 bytes: level None, cost Unrestricted, interface 0,
 * networkInitialized = true, no data-limit/roaming flags.  E_POINTER for
 * NULL; E_INVALIDARG for a non-writable out pointer (nothing written). */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xnetworking_get_connectivity_hint(
    gdkhost_xnetworking_connectivity_hint* hint);

/* HRESULT XNetworkingRegisterConnectivityHintChanged(XTaskQueueHandle,
 *     void* context, callback*, XTaskQueueRegistrationToken*).
 * Sends the documented initial notification with the offline hint (through
 * the supplied queue when it is usable, synchronously otherwise) and returns
 * a non-zero token.  No second notification is ever produced. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xnetworking_register_connectivity_hint_changed(
    gdkhost_xtaskqueue_handle queue, void* context,
    gdkhost_xnetworking_hint_callback callback,
    gdkhost_xtaskqueue_registration_token* token);

/* bool XNetworkingUnregisterConnectivityHintChanged(token, wait).
 * There is never a pending callback, so this returns true for a non-zero
 * token and false for a zero/unknown one; it never blocks. */
GDKHOST_API gdkhost_bool GDKHOST_CALL
gdkhost_xnetworking_unregister_connectivity_hint_changed(
    gdkhost_xtaskqueue_registration_token token, uint8_t wait);

/* XGameSaveInitializeProviderAsync(XUserHandle, const char*, bool,
 * XAsyncBlock*) and ...Result.  The provider is a local save root, never a
 * cloud container. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgamesave_initialize_provider_async(
    void* requesting_user, const char* configuration_id, int sync_on_demand,
    gdkhost_xasync_block* async_block);
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xgamesave_initialize_provider_result(
    gdkhost_xasync_block* async_block, void** provider);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xgamesave_close_provider(
    void* provider);
GDKHOST_API const char* GDKHOST_CALL gdkhost_xgamesave_provider_path(
    void* provider);

/* XStoreCreateContext(const XUserHandle, XStoreContextHandle*).  Always
 * fails closed; *out is NULL. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xstore_create_context(
    const void* user, void** store_context);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xstore_close_context(
    void* store_context);

typedef struct gdkhost_offline_info {
    uint32_t struct_size;
    uint32_t version;            /* 1 */
    uint32_t enabled;
    uint32_t reserved;
    uint64_t user_adds;
    uint64_t user_denied;
    uint64_t gamesave_providers;
    uint64_t gamesave_denied;
    uint64_t store_denied;
    uint64_t device_type_calls;
    gdkhost_hresult last_hresult;
} gdkhost_offline_info;

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_offline_get_info(
    gdkhost_offline_info* info);

#if defined(GDKHOST_ENABLE_GDK_NAMES) && GDKHOST_ENABLE_GDK_NAMES
/* Exact public local probe (no async, no boundary). */
uint32_t GDKHOST_CALL XSystemGetDeviceType(void);
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XOFFLINE_H */
