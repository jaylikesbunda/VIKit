/* xgameruntime.c -- clean-room XGameRuntime lifetime, title id, analytics,
 * local error/event log and diagnostics.
 *
 * Boundary-free by construction: this file contains no XUser, XStore,
 * XGameSave, token, achievement, ERA or entitlement code.  The package mount
 * lives in xpackage.c.
 */
#include "internal.h"
#include "xgameruntime_internal.h"

/* ================================================================== */
/* shared lock and runtime state                                       */
/* ================================================================== */
static SRWLOCK g_state_lock = SRWLOCK_INIT;

static uint32_t g_init_count;
static uint64_t g_init_total;
static uint64_t g_uninit_total;

static gdkhost_xgame_runtime_options g_options;
static uint32_t g_options_received;
static uint32_t g_title_id = GDKHOST_XGAME_SYNTHETIC_TITLE_ID;

static gdkhost_xgame_log_entry g_log[GDKHOST_XGAME_LOG_CAPACITY];
static uint32_t g_log_start;
static uint32_t g_log_count;
static uint64_t g_log_total;
static uint64_t g_log_evicted;
static uint64_t g_error_reports;
static uint64_t g_events;
static uint64_t g_log_next_sequence = 1u;
static int g_ro_activation_considered;

void gdkhost__xgame_lock(void)
{
    AcquireSRWLockExclusive(&g_state_lock);
}

void gdkhost__xgame_unlock(void)
{
    ReleaseSRWLockExclusive(&g_state_lock);
}

int gdkhost__xgame_initialized_locked(void)
{
    return g_init_count != 0u;
}

/* ================================================================== */
/* small helpers                                                      */
/* ================================================================== */
static void copy_string(char* dst, size_t capacity, const char* src)
{
    size_t n;

    if (!dst || capacity == 0u) return;
    if (!src) src = "";
    n = strlen(src);
    if (n >= capacity) n = capacity - 1u;
    memcpy(dst, src, n);
    dst[n] = '\0';
}

/* Caller holds the lock. */
static void log_record_locked(uint32_t kind, uint32_t level,
                              gdkhost_hresult hr, const char* name,
                              const char* detail)
{
    gdkhost_xgame_log_entry* entry;
    uint32_t index;

    if (g_log_count < GDKHOST_XGAME_LOG_CAPACITY) {
        index = (g_log_start + g_log_count) %
                GDKHOST_XGAME_LOG_CAPACITY;
        g_log_count++;
    } else {
        index = g_log_start;
        g_log_start = (g_log_start + 1u) % GDKHOST_XGAME_LOG_CAPACITY;
        g_log_evicted++;
    }

    entry = &g_log[index];
    memset(entry, 0, sizeof *entry);
    entry->sequence = g_log_next_sequence++;
    entry->kind = kind;
    entry->level = level;
    entry->hr = hr;
    entry->thread_id = (uint32_t)GetCurrentThreadId();
    entry->tick_ms = (uint64_t)GetTickCount64();
    copy_string(entry->name, sizeof entry->name, name);
    copy_string(entry->detail, sizeof entry->detail, detail);

    g_log_total++;
    if (kind == GDKHOST_XGAME_LOG_KIND_ERROR) g_error_reports++;
    else if (kind == GDKHOST_XGAME_LOG_KIND_EVENT) g_events++;
}

/* ================================================================== */
/* 1. lifetime                                                        */
/* ================================================================== */
gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_runtime_initialize_ex(
    const gdkhost_xgame_runtime_options* options)
{
    gdkhost_xgame_runtime_options local;
    uint32_t received = 0;
    uint32_t unknown_flags = 0;
    uint32_t unknown_reserved = 0;
    uint32_t oversized = 0;
    size_t i;

    memset(&local, 0, sizeof local);
    local.struct_size = (uint32_t)sizeof local;
    local.version = GDKHOST_XGAME_RUNTIME_OPTIONS_VERSION;

    if (options) {
        uint32_t size = options->struct_size;
        uint32_t version;

        if (size == 0u) size = (uint32_t)sizeof local;
        if (size < (uint32_t)sizeof local) {
            gdkhost_log(1, "XGameRuntimeInitialize: options struct_size too small");
            return GDKHOST_E_INVALIDARG;
        }
        version = options->version;
        if (version > GDKHOST_XGAME_RUNTIME_OPTIONS_VERSION) {
            gdkhost_log(1, "XGameRuntimeInitialize: unknown options version");
            return GDKHOST_E_INVALIDARG;
        }

        /* The caller promised at least sizeof(local) readable bytes.  Read
         * only the host-defined prefix; a larger tail is neither read nor
         * written. */
        memcpy(&local, options, sizeof local);
        local.struct_size = (uint32_t)sizeof local;
        if (local.version == 0u) {
            local.version = GDKHOST_XGAME_RUNTIME_OPTIONS_VERSION;
        }
        received = 1u;
        unknown_flags = local.flags & ~GDKHOST_XGAME_RUNTIME_OPTIONS_KNOWN_FLAGS;
        if (local.reserved0 != 0u) unknown_reserved = 1u;
        for (i = 0; i < GDKHOST_COUNTOF(local.reserved); ++i) {
            if (local.reserved[i] != 0u) unknown_reserved = 1u;
        }
        oversized = (options->struct_size > sizeof local) ? 1u : 0u;
    }

    gdkhost__xgame_lock();
    if (g_init_count == UINT32_MAX) {
        gdkhost__xgame_unlock();
        gdkhost_log(1, "XGameRuntimeInitialize: reference count overflow");
        return GDKHOST_E_OUTOFMEMORY;
    }
    g_init_count++;
    g_init_total++;
    if (received) {
        g_options = local;
        g_options_received = 1u;
    }
    gdkhost__xgame_unlock();

    if (unknown_flags) {
        char msg[128];
        (void)snprintf(msg, sizeof msg,
                       "XGameRuntimeInitialize: preserving unknown flags 0x%08lX",
                       (unsigned long)unknown_flags);
        gdkhost_log(1, msg);
    }
    if (unknown_reserved) {
        gdkhost_log(1, "XGameRuntimeInitialize: preserving unknown reserved words");
    }
    if (oversized) {
        gdkhost_log(2, "XGameRuntimeInitialize: larger options struct; "
                       "host read only its own prefix");
    }
    gdkhost_log(2, "XGameRuntimeInitialize: reference acquired");

    /* Optional C++/CX activation hook.  A C++/CX title reaches its runtime
     * classes through combase; on a PC those classes may be unregistered.
     * GDKHOST_RO_ACTIVATION=1 installs the vccorlib-aware detour once (see
     * gdkhost/roactivation.h).  It is opt-in because patching combase is an
     * invasive, process-wide action. */
    if (!g_ro_activation_considered) {
        const char* env = getenv("GDKHOST_RO_ACTIVATION");
        g_ro_activation_considered = 1;
        if (env && (env[0] == '1' || env[0] == 'y' || env[0] == 'Y' ||
                    env[0] == 't' || env[0] == 'T')) {
            gdkhost_hresult ro = gdkhost_ro_activation_install();
            gdkhost_log(ro == GDKHOST_S_OK ? 2 : 1,
                        ro == GDKHOST_S_OK
                            ? "XGameRuntimeInitialize: combase activation hook "
                              "installed (GDKHOST_RO_ACTIVATION)"
                            : "XGameRuntimeInitialize: combase activation hook "
                              "refused; combase untouched");
        }
    }
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_runtime_initialize(void)
{
    return gdkhost_xgame_runtime_initialize_ex(NULL);
}

void GDKHOST_CALL
gdkhost_xgame_runtime_uninitialize(void)
{
    int released = 0;

    gdkhost__xgame_lock();
    g_uninit_total++;
    if (g_init_count != 0u) {
        g_init_count--;
        if (g_init_count == 0u) {
            released = 1;
            gdkhost__xpackage_reset_locked();
            memset(&g_options, 0, sizeof g_options);
            g_options_received = 0u;
            g_title_id = GDKHOST_XGAME_SYNTHETIC_TITLE_ID;
        }
    }
    gdkhost__xgame_unlock();

    if (released) {
        gdkhost_log(2, "XGameRuntimeUninitialize: final reference released");
        /* Mirror the optional install: the detour never outlives the runtime
         * it was installed for. */
        if (gdkhost_ro_activation_installed() == GDKHOST_TRUE) {
            gdkhost_ro_activation_uninstall();
            gdkhost_log(2, "XGameRuntimeUninitialize: combase activation hook "
                           "removed");
        }
        g_ro_activation_considered = 0;
    } else {
        gdkhost_log(3, "XGameRuntimeUninitialize: no reference to release");
    }
}

gdkhost_bool GDKHOST_CALL
gdkhost_xgame_runtime_is_initialized(void)
{
    gdkhost_bool result;
    gdkhost__xgame_lock();
    result = (g_init_count != 0u) ? GDKHOST_TRUE : GDKHOST_FALSE;
    gdkhost__xgame_unlock();
    return result;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_runtime_get_info(gdkhost_xgame_runtime_info* info)
{
    if (!info) return GDKHOST_E_POINTER;
    if (info->struct_size != 0u &&
        info->struct_size < (uint32_t)sizeof *info) {
        return GDKHOST_E_INVALIDARG;
    }
    if (info->version > GDKHOST_XGAME_RUNTIME_INFO_VERSION) {
        return GDKHOST_E_INVALIDARG;
    }

    gdkhost__xgame_lock();
    memset(info, 0, sizeof *info);
    info->struct_size = (uint32_t)sizeof *info;
    info->version = GDKHOST_XGAME_RUNTIME_INFO_VERSION;
    info->is_initialized = (g_init_count != 0u) ? 1u : 0u;
    info->init_count = g_init_count;
    info->init_total = g_init_total;
    info->uninit_total = g_uninit_total;
    info->title_id = g_title_id;
    info->options_received = g_options_received;
    info->options_flags = g_options_received ? g_options.flags : 0u;
    info->active_mounts = gdkhost__xpackage_active_count_locked();
    info->mount_limit = GDKHOST_XPACKAGE_MAX_MOUNTS;
    if (g_options_received) {
        memcpy(info->options_reserved, g_options.reserved,
               sizeof info->options_reserved);
    }
    info->error_reports = g_error_reports;
    info->events = g_events;
    info->log_total = g_log_total;
    info->log_evicted = g_log_evicted;
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

/* ================================================================== */
/* 2. title identity                                                  */
/* ================================================================== */
gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_get_xbox_title_id(uint32_t* title_id)
{
    if (!title_id) return GDKHOST_E_POINTER;
    gdkhost__xgame_lock();
    *title_id = g_title_id;
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_set_xbox_title_id(uint32_t title_id)
{
    if (title_id == 0u || title_id == GDKHOST_XGAME_RETAIL_TITLE_ID) {
        gdkhost_log(1, "XGameGetXboxTitleId: refusing a zero or retail title id");
        return GDKHOST_E_INVALIDARG;
    }
    gdkhost__xgame_lock();
    g_title_id = title_id;
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

/* ================================================================== */
/* 3. host analytics                                                  */
/* ================================================================== */
typedef LONG (WINAPI* fn_rtl_get_version)(OSVERSIONINFOW*);

static void host_os_version(OSVERSIONINFOW* vi)
{
    HMODULE ntdll;
    fn_rtl_get_version fn = NULL;

    memset(vi, 0, sizeof *vi);
    vi->dwOSVersionInfoSize = (DWORD)sizeof *vi;

    ntdll = GetModuleHandleW(L"ntdll.dll");
    if (ntdll) {
        fn = (fn_rtl_get_version)(void*)GetProcAddress(ntdll, "RtlGetVersion");
    }
    if (fn && fn(vi) != 0) {
        memset(vi, 0, sizeof *vi);
    }
}

static const char* host_architecture_name(void)
{
    SYSTEM_INFO si;
    memset(&si, 0, sizeof si);
    GetNativeSystemInfo(&si);
    switch (si.wProcessorArchitecture) {
    case 9:  return "x64";    /* PROCESSOR_ARCHITECTURE_AMD64 */
    case 0:  return "x86";    /* PROCESSOR_ARCHITECTURE_INTEL */
    case 12: return "arm64";  /* PROCESSOR_ARCHITECTURE_ARM64 */
    case 5:  return "arm";    /* PROCESSOR_ARCHITECTURE_ARM */
    default: return "unknown";
    }
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xsystem_get_analytics_info(gdkhost_xsystem_analytics_info* info)
{
    OSVERSIONINFOW vi;
    uint32_t pid;

    if (!info) return GDKHOST_E_POINTER;
    if (info->struct_size != 0u &&
        info->struct_size < (uint32_t)sizeof *info) {
        return GDKHOST_E_INVALIDARG;
    }
    if (info->version > GDKHOST_XSYSTEM_ANALYTICS_INFO_VERSION) {
        return GDKHOST_E_INVALIDARG;
    }

    host_os_version(&vi);
    pid = (uint32_t)GetCurrentProcessId();

    memset(info, 0, sizeof *info);
    info->struct_size = (uint32_t)sizeof *info;
    info->version = GDKHOST_XSYSTEM_ANALYTICS_INFO_VERSION;

    /* Host facts.  The host is a PC; it must never claim to be a console. */
    info->device_type = GDKHOST_XSYSTEM_DEVICE_TYPE_PC;
    info->is_console = 0u;
    info->is_scarlett = 0u;
    info->is_64bit =
#if defined(_WIN64) || defined(__x86_64__)
        1u;
#else
        0u;
#endif
    info->os_major = vi.dwMajorVersion;
    info->os_minor = vi.dwMinorVersion;
    info->os_build = vi.dwBuildNumber;
    info->os_revision = 0u; /* OSVERSIONINFOW has no revision field */
    info->process_id = pid;
    (void)snprintf(info->os_version, sizeof info->os_version,
                   "%lu.%lu.%lu",
                   (unsigned long)vi.dwMajorVersion,
                   (unsigned long)vi.dwMinorVersion,
                   (unsigned long)vi.dwBuildNumber);
    copy_string(info->sandbox_id, sizeof info->sandbox_id, "PC");
    (void)snprintf(info->device_id, sizeof info->device_id,
                   "host-pc-%08lX", (unsigned long)pid);
    copy_string(info->architecture, sizeof info->architecture,
                host_architecture_name());
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* 3b. XSystemGetAnalyticsInfo -- exact console ABI                   */
/* ------------------------------------------------------------------ */
/* SOURCED: docs.xbox.com XSystemGetAnalyticsInfo and the public
 * XSystemAnalyticsInfo / XVersion structures.  The console form is
 * `XSystemAnalyticsInfo XSystemGetAnalyticsInfo(void)`: no arguments, the
 * structure returned by value.  On x64 the compiler lowers that to the
 * Microsoft hidden-return-pointer form (result buffer in RCX, returned in
 * RAX); writing the struct through the returned pointer is the same code
 * either way.  The host reports the real host OS version in both XVersion
 * fields and never claims an Xbox family or form. */
gdkhost_xsystem_analytics_info_exact GDKHOST_CALL
gdkhost_xsystem_get_analytics_info_exact(void)
{
    gdkhost_xsystem_analytics_info_exact info;
    OSVERSIONINFOW vi;

    host_os_version(&vi);
    memset(&info, 0, sizeof info);
    info.os_version.major = (uint16_t)vi.dwMajorVersion;
    info.os_version.minor = (uint16_t)vi.dwMinorVersion;
    info.os_version.build = (uint16_t)(vi.dwBuildNumber & 0xFFFFu);
    info.os_version.revision = 0u; /* OSVERSIONINFOW has no revision field */
    /* The game was launched from this same host OS. */
    info.hosting_os_version = info.os_version;
    copy_string(info.family, sizeof info.family, "Windows");
    copy_string(info.form, sizeof info.form, "PC");
    return info;
}

/* ================================================================== */
/* 4. local error / event log                                         */
/* ================================================================== */
void GDKHOST_CALL
gdkhost_xerror_report(gdkhost_hresult hr, const char* context)
{
    char message[256];
    char detail[192];

    /* XErrorReport's real signature is unrecovered: xvalkyrie models
     * void(HRESULT, const char*), but a second parameter that is really a
     * struct/opaque pointer must never be dereferenced as a C string.  The
     * bounded reader walks readable pages only, so a wrong-typed argument is
     * reported as "<unreadable>" instead of faulting the host. */
    gdkhost__safe_string(context, detail, sizeof detail, "(null context)");

    gdkhost__xgame_lock();
    log_record_locked(GDKHOST_XGAME_LOG_KIND_ERROR, 0u, hr,
                      "XErrorReport", detail);
    gdkhost__xgame_unlock();

    (void)snprintf(message, sizeof message,
                   "XErrorReport hr=0x%08lX context=%s",
                   (unsigned long)(uint32_t)hr, detail);
    gdkhost_log(0, message);
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_event_emit(const char* name, const char* json_payload)
{
    char safe_name[GDKHOST_XGAME_LOG_NAME_MAX];
    char safe_payload[GDKHOST_XGAME_LOG_DETAIL_MAX];

    if (!name) return GDKHOST_E_POINTER;
    /* Host diagnostic only.  The XGameEvent and XGameTelemetry import
     * wildcards are REFUSED, not bound to this function (their signatures are
     * not recovered), so this path is reached only from host code -- but it
     * is still bounded so a bad argument cannot fault the host. */
    gdkhost__safe_string(name, safe_name, sizeof safe_name, "");
    gdkhost__safe_string(json_payload, safe_payload, sizeof safe_payload, "");

    gdkhost__xgame_lock();
    log_record_locked(GDKHOST_XGAME_LOG_KIND_EVENT, 3u, GDKHOST_S_OK,
                      safe_name, safe_payload);
    gdkhost__xgame_unlock();

    gdkhost_log(3, safe_name);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_telemetry_event(const char* name, const char* json_payload)
{
    return gdkhost_xgame_event_emit(name, json_payload);
}

/* ------------------------------------------------------------------ */
/* 4b. XGameEventWrite -- exact console ABI                           */
/* ------------------------------------------------------------------ */
/* SOURCED: docs.xbox.com XGameEventWrite.  Six pointer-sized arguments:
 * user (XUserHandle, opaque), serviceConfigId, playSessionId, eventName,
 * dimensionsJson, measurementsJson.  The host records the event name and a
 * compact summary of the dimension/measurement JSON in the local ring and
 * returns S_OK.  Nothing is uploaded and no network handle is opened. */
gdkhost_hresult GDKHOST_CALL gdkhost_xgame_event_write(
    void* user, const char* service_config_id, const char* play_session_id,
    const char* event_name, const char* dimensions_json,
    const char* measurements_json)
{
    char detail[GDKHOST_XGAME_LOG_DETAIL_MAX];
    char safe_name[GDKHOST_XGAME_LOG_NAME_MAX];
    char scid[24];
    char session[24];
    char dims[48];
    char meas[48];

    (void)user; /* opaque XUserHandle; the local log has no identity */
    if (!event_name) return GDKHOST_E_POINTER;

    /* The six-argument shape is public and exact, but the host still bounds
     * every string it copies so an over-long or wrong-typed argument cannot
     * be read past a readable page. */
    gdkhost__safe_string(service_config_id, scid, sizeof scid, "");
    gdkhost__safe_string(play_session_id, session, sizeof session, "");
    gdkhost__safe_string(dimensions_json, dims, sizeof dims, "");
    gdkhost__safe_string(measurements_json, meas, sizeof meas, "");
    gdkhost__safe_string(event_name, safe_name, sizeof safe_name, "");

    (void)snprintf(detail, sizeof detail, "scid=%s session=%s dims=%s meas=%s",
                   scid, session, dims, meas);

    gdkhost__xgame_lock();
    log_record_locked(GDKHOST_XGAME_LOG_KIND_EVENT, 3u, GDKHOST_S_OK,
                      safe_name, detail);
    gdkhost__xgame_unlock();

    gdkhost_log(3, safe_name);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xerror_report_count(uint64_t* count)
{
    if (!count) return GDKHOST_E_POINTER;
    gdkhost__xgame_lock();
    *count = g_error_reports;
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_event_count(uint64_t* count)
{
    if (!count) return GDKHOST_E_POINTER;
    gdkhost__xgame_lock();
    *count = g_events;
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_log_get(uint32_t index, gdkhost_xgame_log_entry* entry)
{
    gdkhost_hresult result = GDKHOST_S_OK;
    uint32_t actual;

    if (!entry) return GDKHOST_E_POINTER;

    gdkhost__xgame_lock();
    if (index >= g_log_count) {
        memset(entry, 0, sizeof *entry);
        result = GDKHOST_S_FALSE;
    } else {
        actual = (g_log_start + index) % GDKHOST_XGAME_LOG_CAPACITY;
        *entry = g_log[actual];
    }
    gdkhost__xgame_unlock();
    return result;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_xgame_log_stats_get(gdkhost_xgame_log_stats* stats)
{
    if (!stats) return GDKHOST_E_POINTER;
    if (stats->struct_size != 0u &&
        stats->struct_size < (uint32_t)sizeof *stats) {
        return GDKHOST_E_INVALIDARG;
    }
    if (stats->version > GDKHOST_XGAME_LOG_STATS_VERSION) {
        return GDKHOST_E_INVALIDARG;
    }

    gdkhost__xgame_lock();
    memset(stats, 0, sizeof *stats);
    stats->struct_size = (uint32_t)sizeof *stats;
    stats->version = GDKHOST_XGAME_LOG_STATS_VERSION;
    stats->capacity = GDKHOST_XGAME_LOG_CAPACITY;
    stats->count = g_log_count;
    stats->total = g_log_total;
    stats->evicted = g_log_evicted;
    stats->error_reports = g_error_reports;
    stats->events = g_events;
    stats->next_sequence = g_log_next_sequence;
    gdkhost__xgame_unlock();
    return GDKHOST_S_OK;
}

void GDKHOST_CALL
gdkhost_xgame_log_clear(void)
{
    gdkhost__xgame_lock();
    memset(g_log, 0, sizeof g_log);
    g_log_start = 0u;
    g_log_count = 0u;
    g_log_total = 0u;
    g_log_evicted = 0u;
    g_error_reports = 0u;
    g_events = 0u;
    g_log_next_sequence = 1u;
    gdkhost__xgame_unlock();
}
