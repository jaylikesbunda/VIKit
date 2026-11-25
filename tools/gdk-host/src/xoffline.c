/* xoffline.c -- explicit, logged offline-only policy for startup probes. */
#include "internal.h"
#include "gdkhost/xoffline.h"

#include <stdlib.h>

#define LOCAL_USER_MAGIC    0x4F465553u /* "OFUS" */
#define LOCAL_PROVIDER_MAGIC 0x4F465056u /* "OFPV" */

typedef struct local_user {
    uint32_t magic;
    uint32_t reserved;
} local_user;

typedef struct local_provider {
    uint32_t magic;
    uint32_t reserved;
    char path[320];
} local_provider;

static local_user g_local_user = { LOCAL_USER_MAGIC, 0u };
static local_provider g_local_provider = { LOCAL_PROVIDER_MAGIC, 0u, "" };

static SRWLOCK g_offline_lock = SRWLOCK_INIT;
static int g_enabled = -1; /* -1 = not loaded */
static int g_device_type_logged;
static int g_net_hint_logged;
static gdkhost_offline_info g_info;

static int parse_boolean(const char* text)
{
    if (!text) return -1;
    if (_stricmp(text, "1") == 0 || _stricmp(text, "true") == 0 ||
        _stricmp(text, "yes") == 0 || _stricmp(text, "on") == 0) {
        return 1;
    }
    if (_stricmp(text, "0") == 0 || _stricmp(text, "false") == 0 ||
        _stricmp(text, "no") == 0 || _stricmp(text, "off") == 0) {
        return 0;
    }
    return -1;
}

static void load_environment_locked(void)
{
    char value[32];
    DWORD length;

    if (g_enabled >= 0) return;
    length = GetEnvironmentVariableA("GDKHOST_OFFLINE", value,
                                     (DWORD)sizeof value);
    if (length > 0u && length < sizeof value) {
        int parsed = parse_boolean(value);
        g_enabled = parsed >= 0 ? parsed : 0;
    } else {
        g_enabled = 0;
    }
}

void GDKHOST_CALL gdkhost_offline_set_enabled(int enabled)
{
    int value = enabled ? 1 : 0;

    AcquireSRWLockExclusive(&g_offline_lock);
    g_enabled = value;
    ReleaseSRWLockExclusive(&g_offline_lock);
    gdkhost_log(2, value ? "offline policy: enabled (local synthetic profile, "
                           "local saves; Store/Live/XVC remain refused)"
                         : "offline policy: disabled (startup probes fail "
                           "closed)");
}

int GDKHOST_CALL gdkhost_offline_get_enabled(void)
{
    int value;
    AcquireSRWLockExclusive(&g_offline_lock);
    load_environment_locked();
    value = g_enabled;
    ReleaseSRWLockExclusive(&g_offline_lock);
    return value;
}

void GDKHOST_CALL gdkhost_offline_reset(void)
{
    AcquireSRWLockExclusive(&g_offline_lock);
    g_enabled = -1;
    g_device_type_logged = 0;
    g_net_hint_logged = 0;
    memset(&g_info, 0, sizeof g_info);
    ReleaseSRWLockExclusive(&g_offline_lock);
}

int GDKHOST_CALL gdkhost_offline_parse_cli(int argc,
                                           const char* const* argv)
{
    int index;
    int applied = 0;

    if (!argv) return 0;
    for (index = 1; index < argc; ++index) {
        const char* argument = argv[index];
        if (!argument) continue;
        if (strcmp(argument, "--offline") == 0) {
            gdkhost_offline_set_enabled(1);
            applied = 1;
        } else if (strcmp(argument, "--online") == 0) {
            gdkhost_offline_set_enabled(0);
            applied = 1;
        } else if (strncmp(argument, "--offline=", 10) == 0) {
            int parsed = parse_boolean(argument + 10);
            if (parsed >= 0) {
                gdkhost_offline_set_enabled(parsed);
                applied = 1;
            } else {
                gdkhost_log(1, "offline policy: unrecognised --offline= value; "
                               "ignored");
            }
        }
    }
    return applied;
}

static void note(gdkhost_hresult hr)
{
    AcquireSRWLockExclusive(&g_offline_lock);
    g_info.last_hresult = hr;
    ReleaseSRWLockExclusive(&g_offline_lock);
}

static void bump(uint32_t offset)
{
    AcquireSRWLockExclusive(&g_offline_lock);
    *(uint64_t*)((uint8_t*)&g_info + offset) += 1u;
    ReleaseSRWLockExclusive(&g_offline_lock);
}

#define BUMP(name) bump((uint32_t)offsetof(gdkhost_offline_info, name))

static gdkhost_hresult GDKHOST_CALL offline_work(
    gdkhost_xasync_block* async_block)
{
    (void)async_block;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xuser_add_async(
    uint32_t options, gdkhost_xasync_block* async_block)
{
    if (!async_block) return GDKHOST_E_POINTER;
    if (!gdkhost_offline_get_enabled()) {
        BUMP(user_denied);
        note(GDKHOST_E_ACCESSDENIED);
        gdkhost_log(1, "XUserAddAsync: offline policy is disabled; refusing to "
                       "synthesise a user (E_ACCESSDENIED)");
        return GDKHOST_E_ACCESSDENIED;
    }
    BUMP(user_adds);
    note(GDKHOST_S_OK);
    gdkhost_log(2, "XUserAddAsync: offline policy returns the synthetic local "
                   "profile (never an Xbox identity)");
    (void)options;
    return gdkhost_xasync_run(async_block, offline_work);
}

gdkhost_hresult GDKHOST_CALL gdkhost_xuser_add_result(
    gdkhost_xasync_block* async_block, void** user)
{
    gdkhost_hresult hr;

    if (!user) return GDKHOST_E_POINTER;
    *user = NULL;
    if (!async_block) return GDKHOST_E_POINTER;
    hr = gdkhost_xasync_get_status(async_block, true);
    if (hr < 0) return hr;
    if (!gdkhost_offline_get_enabled()) return GDKHOST_E_ACCESSDENIED;
    *user = &g_local_user;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xuser_close_handle(void* user)
{
    if (!user) return GDKHOST_S_OK;
    if (user == &g_local_user) return GDKHOST_S_OK;
    return GDKHOST_E_INVALIDARG;
}

uint32_t GDKHOST_CALL gdkhost_xsystem_get_device_type(void)
{
    int log_now = 0;

    BUMP(device_type_calls);
    AcquireSRWLockExclusive(&g_offline_lock);
    if (!g_device_type_logged) {
        g_device_type_logged = 1;
        log_now = 1;
    }
    ReleaseSRWLockExclusive(&g_offline_lock);
    if (log_now) {
        gdkhost_log(2, "XSystemGetDeviceType: host reports Pc (1); no console "
                       "or Scarlett claim");
    }
    return GDKHOST_XSYSTEM_DEVICE_TYPE_PC;
}

/* ------------------------------------------------------------------ */
/* XNetworking: instant offline answer                                */
/* ------------------------------------------------------------------ */
_Static_assert(sizeof(gdkhost_xnetworking_connectivity_hint) == 16,
               "XNetworkingConnectivityHint is 16 bytes");
_Static_assert(offsetof(gdkhost_xnetworking_connectivity_hint,
                        iana_interface_type) == 0x08,
               "ianaInterfaceType is +0x08");
_Static_assert(offsetof(gdkhost_xnetworking_connectivity_hint,
                        network_initialized) == 0x0C,
               "networkInitialized is +0x0C");
_Static_assert(offsetof(gdkhost_xnetworking_connectivity_hint, roaming) == 0x0F,
               "roaming is +0x0F");

static volatile LONG64 g_xnet_token;

static void fill_offline_hint(gdkhost_xnetworking_connectivity_hint* hint)
{
    memset(hint, 0, sizeof *hint);
    hint->connectivity_level = GDKHOST_XNETWORK_CONNECTIVITY_NONE;
    hint->connectivity_cost = GDKHOST_XNETWORK_COST_UNRESTRICTED;
    hint->iana_interface_type = 0u;
    /* The documented wait pattern blocks on !networkInitialized, so the host
     * must report initialized: there is no network to wait for. */
    hint->network_initialized = 1u;
    hint->approaching_data_limit = 0u;
    hint->over_data_limit = 0u;
    hint->roaming = 0u;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xnetworking_get_connectivity_hint(
    gdkhost_xnetworking_connectivity_hint* hint)
{
    int log_now = 0;

    if (!hint) return GDKHOST_E_POINTER;
    if (!gdkhost__writable_range(hint, sizeof *hint)) return GDKHOST_E_INVALIDARG;
    fill_offline_hint(hint);
    AcquireSRWLockExclusive(&g_offline_lock);
    if (!g_net_hint_logged) {
        g_net_hint_logged = 1;
        log_now = 1;
    }
    ReleaseSRWLockExclusive(&g_offline_lock);
    if (log_now) {
        gdkhost_log(2, "XNetworkingGetConnectivityHint: initialized, level "
                       "None (offline); no socket or service is touched");
    }
    return GDKHOST_S_OK;
}

typedef struct xnet_registration {
    gdkhost_xnetworking_hint_callback callback;
    void* context;
    gdkhost_xnetworking_connectivity_hint hint;
} xnet_registration;

static void GDKHOST_CALL xnet_registration_run(void* parameter, bool canceled)
{
    xnet_registration* registration = (xnet_registration*)parameter;
    (void)canceled;
    if (!registration) return;
    if (registration->callback) {
        registration->callback(registration->context, &registration->hint);
    }
    free(registration);
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xnetworking_register_connectivity_hint_changed(
    gdkhost_xtaskqueue_handle queue, void* context,
    gdkhost_xnetworking_hint_callback callback,
    gdkhost_xtaskqueue_registration_token* token)
{
    xnet_registration* registration;

    if (!token) return GDKHOST_E_POINTER;
    token->token = 0u;
    if (!gdkhost__writable_range(token, sizeof *token)) {
        return GDKHOST_E_INVALIDARG;
    }
    if (!callback) return GDKHOST_E_POINTER;
    registration = (xnet_registration*)calloc(1, sizeof *registration);
    if (!registration) return GDKHOST_E_OUTOFMEMORY;
    registration->callback = callback;
    registration->context = context;
    fill_offline_hint(&registration->hint);
    token->token = (uint64_t)InterlockedIncrement64(&g_xnet_token);

    /* The documented contract sends an initial notification.  Deliver it
     * through the caller's queue when possible so the callback runs on the
     * thread the title asked for; an immediate/manual queue or a failed
     * submit falls back to this call, which still cannot block. */
    if (gdkhost_xtaskqueue_submit_callback(
            queue, GDKHOST_XTASKQUEUE_PORT_WORK, registration,
            xnet_registration_run) < 0) {
        xnet_registration_run(registration, false);
    }
    gdkhost_log(2, "XNetworkingRegisterConnectivityHintChanged: initial "
                   "offline notification delivered; no second notification "
                   "exists on this host");
    return GDKHOST_S_OK;
}

gdkhost_bool GDKHOST_CALL
gdkhost_xnetworking_unregister_connectivity_hint_changed(
    gdkhost_xtaskqueue_registration_token token, uint8_t wait)
{
    (void)wait;
    /* There is never a pending notification, so unregistration is immediate
     * and never blocks.  A zero token was never issued by this host. */
    if (token.token == 0u) return GDKHOST_FALSE;
    return GDKHOST_TRUE;
}

static void build_provider_path(void)
{
    wchar_t base[260];
    wchar_t wide[320];
    char utf8[320];
    DWORD length;
    int written;
    int converted;

    if (g_local_provider.path[0]) return;
    length = GetEnvironmentVariableW(L"LOCALAPPDATA", base,
                                     (DWORD)(sizeof base / sizeof base[0]));
    if (length == 0u || length >= sizeof base / sizeof base[0]) {
        length = GetTempPathW((DWORD)(sizeof base / sizeof base[0]), base);
        if (length == 0u || length >= sizeof base / sizeof base[0]) {
            memcpy(g_local_provider.path, "local-saves",
                   sizeof "local-saves");
            return;
        }
    }
    written = _snwprintf(wide, sizeof wide / sizeof wide[0],
                         L"%s%s%s", base,
                         (base[length - 1u] == L'\\' || base[length - 1u] == L'/')
                             ? L"" : L"\\",
                         L"gdkhost\\saves");
    if (written <= 0) {
        memcpy(g_local_provider.path, "local-saves", sizeof "local-saves");
        return;
    }
    converted = WideCharToMultiByte(CP_UTF8, 0, wide, -1, utf8,
                                    (int)sizeof utf8, NULL, NULL);
    if (converted <= 0) {
        memcpy(g_local_provider.path, "local-saves", sizeof "local-saves");
        return;
    }
    memcpy(g_local_provider.path, utf8, (size_t)converted);
}

gdkhost_hresult GDKHOST_CALL gdkhost_xgamesave_initialize_provider_async(
    void* requesting_user, const char* configuration_id, int sync_on_demand,
    gdkhost_xasync_block* async_block)
{
    if (!async_block) return GDKHOST_E_POINTER;
    if (!configuration_id) return GDKHOST_E_POINTER;
    if (!gdkhost_offline_get_enabled()) {
        BUMP(gamesave_denied);
        note(GDKHOST_E_ACCESSDENIED);
        gdkhost_log(1, "XGameSaveInitializeProviderAsync: offline policy is "
                       "disabled; refusing a cloud provider (E_ACCESSDENIED)");
        return GDKHOST_E_ACCESSDENIED;
    }
    AcquireSRWLockExclusive(&g_offline_lock);
    build_provider_path();
    ReleaseSRWLockExclusive(&g_offline_lock);
    BUMP(gamesave_providers);
    note(GDKHOST_S_OK);
    gdkhost_log(2, "XGameSaveInitializeProviderAsync: offline policy returns a "
                   "local save root; no cloud sync is performed");
    (void)requesting_user;
    (void)sync_on_demand;
    return gdkhost_xasync_run(async_block, offline_work);
}

gdkhost_hresult GDKHOST_CALL gdkhost_xgamesave_initialize_provider_result(
    gdkhost_xasync_block* async_block, void** provider)
{
    gdkhost_hresult hr;

    if (!provider) return GDKHOST_E_POINTER;
    *provider = NULL;
    if (!async_block) return GDKHOST_E_POINTER;
    hr = gdkhost_xasync_get_status(async_block, true);
    if (hr < 0) return hr;
    if (!gdkhost_offline_get_enabled()) return GDKHOST_E_ACCESSDENIED;
    *provider = &g_local_provider;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xgamesave_close_provider(void* provider)
{
    if (!provider) return GDKHOST_S_OK;
    if (provider == &g_local_provider) return GDKHOST_S_OK;
    return GDKHOST_E_INVALIDARG;
}

const char* GDKHOST_CALL gdkhost_xgamesave_provider_path(void* provider)
{
    if (provider != &g_local_provider) return NULL;
    AcquireSRWLockExclusive(&g_offline_lock);
    build_provider_path();
    ReleaseSRWLockExclusive(&g_offline_lock);
    return g_local_provider.path;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xstore_create_context(
    const void* user, void** store_context)
{
    gdkhost_hresult hr;

    if (!store_context) return GDKHOST_E_POINTER;
    *store_context = NULL;
    (void)user;
    if (gdkhost_offline_get_enabled()) {
        hr = GDKHOST_E_OFFLINE;
        gdkhost_log(1, "XStoreCreateContext: offline mode has no Store, "
                       "licence or entitlement context (E_OFFLINE)");
    } else {
        hr = GDKHOST_E_ACCESSDENIED;
        gdkhost_log(1, "XStoreCreateContext: Store is a boundary; refusing "
                       "(E_ACCESSDENIED)");
    }
    BUMP(store_denied);
    note(hr);
    return hr;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xstore_close_context(
    void* store_context)
{
    if (!store_context) return GDKHOST_S_OK;
    /* No Store context is ever created, so a non-NULL handle is foreign. */
    return GDKHOST_E_INVALIDARG;
}

gdkhost_hresult GDKHOST_CALL gdkhost_offline_get_info(
    gdkhost_offline_info* info)
{
    if (!info) return GDKHOST_E_POINTER;
    if (info->struct_size != 0u &&
        info->struct_size < (uint32_t)sizeof *info) {
        return GDKHOST_E_INVALIDARG;
    }
    if (info->version > 1u) return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&g_offline_lock);
    load_environment_locked();
    *info = g_info;
    info->enabled = (uint32_t)(g_enabled ? 1 : 0);
    ReleaseSRWLockExclusive(&g_offline_lock);
    info->struct_size = (uint32_t)sizeof *info;
    info->version = 1u;
    return GDKHOST_S_OK;
}
