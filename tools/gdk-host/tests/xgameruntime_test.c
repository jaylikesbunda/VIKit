/* xgameruntime_test.c -- focused exercise of the clean-room
 * XGameRuntime / package-mount / platform-services seam.
 *
 * No package binary, game data or network path is involved.  The mount test
 * creates and removes one temporary local directory.
 */
#include "gdkhost/gdkhost.h"

#include <windows.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

static LONG g_checks = 0;
static LONG g_failures = 0;
static int g_saw_flags_log = 0;
static int g_saw_reserved_log = 0;

static void GDKHOST_CALL capture_log(int level, const char* message)
{
    (void)level;
    if (!message) return;
    if (strstr(message, "unknown flags") != NULL) g_saw_flags_log = 1;
    if (strstr(message, "unknown reserved") != NULL) g_saw_reserved_log = 1;
}

static void check(int condition, const char* what)
{
    InterlockedIncrement(&g_checks);
    if (!condition) {
        InterlockedIncrement(&g_failures);
        printf("FAIL  %s\n", what);
    } else {
        printf("ok    %s\n", what);
    }
}

static void check_hr(gdkhost_hresult hr, gdkhost_hresult expected,
                     const char* what)
{
    if (hr != expected) {
        printf("FAIL  %s (hr=0x%08lX expected 0x%08lX)\n", what,
               (unsigned long)(uint32_t)hr,
               (unsigned long)(uint32_t)expected);
        InterlockedIncrement(&g_checks);
        InterlockedIncrement(&g_failures);
    } else {
        check(1, what);
    }
}

static void reset_runtime(void)
{
    int i;
    for (i = 0; i < 8; ++i) gdkhost_xgame_runtime_uninitialize();
    gdkhost_xgame_log_clear();
}

static int make_temp_dir(wchar_t* out, size_t capacity)
{
    wchar_t base[MAX_PATH];
    DWORD length;
    int attempt;

    length = GetTempPathW(MAX_PATH, base);
    if (length == 0 || length >= MAX_PATH) return 0;

    for (attempt = 0; attempt < 100; ++attempt) {
        int written = swprintf(out, capacity, L"%sgdkhost-xgr-%lu-%d",
                               base, (unsigned long)GetCurrentProcessId(),
                               attempt);
        if (written <= 0) return 0;
        if (CreateDirectoryW(out, NULL)) return 1;
        if (GetLastError() != ERROR_ALREADY_EXISTS) return 0;
    }
    return 0;
}

static int wide_to_utf8(const wchar_t* text, char* out, size_t capacity)
{
    int n = WideCharToMultiByte(CP_UTF8, 0, text, -1, out,
                                (int)capacity, NULL, NULL);
    return n > 0;
}

static void make_missing_path(const char* root, char* out, size_t capacity)
{
    char suffix[32];
    size_t root_length = strlen(root);
    int written = snprintf(suffix, sizeof suffix, "\\gdkhost-missing-%lu",
                           (unsigned long)GetCurrentProcessId());

    if (written <= 0 || root_length + (size_t)written >= capacity) {
        out[0] = '\0';
        return;
    }
    memcpy(out, root, root_length);
    memcpy(out + root_length, suffix, (size_t)written + 1u);
}

/* ------------------------------------------------------------------ */
static void test_lifetime(void)
{
    gdkhost_xgame_runtime_info info;
    gdkhost_xgame_runtime_options options;

    printf("\n[xgameruntime] lifetime, ref-count and options\n");
    reset_runtime();

    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_FALSE,
          "starts uninitialized");
    check_hr(gdkhost_xgame_runtime_get_info(NULL), GDKHOST_E_POINTER,
             "get_info(NULL) is E_POINTER");

    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    info.version = GDKHOST_XGAME_RUNTIME_INFO_VERSION;
    check_hr(gdkhost_xgame_runtime_get_info(&info), GDKHOST_S_OK,
             "get_info before init");
    check(info.is_initialized == 0u && info.init_count == 0u,
          "info reports zero references before init");

    check_hr(gdkhost_xgame_runtime_initialize(), GDKHOST_S_OK,
             "initialize");
    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_TRUE,
          "is_initialized after initialize");

    check_hr(gdkhost_xgame_runtime_initialize(), GDKHOST_S_OK,
             "double initialize returns S_OK");
    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check_hr(gdkhost_xgame_runtime_get_info(&info), GDKHOST_S_OK,
             "get_info after double init");
    check(info.init_count == 2u && info.is_initialized == 1u,
          "double init holds two references");

    gdkhost_xgame_runtime_uninitialize();
    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check_hr(gdkhost_xgame_runtime_get_info(&info), GDKHOST_S_OK,
             "get_info after one uninit");
    check(info.init_count == 1u && info.is_initialized == 1u,
          "one uninit leaves one reference");

    gdkhost_xgame_runtime_uninitialize();
    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_FALSE,
          "last uninit releases the runtime");

    gdkhost_xgame_runtime_uninitialize();
    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_FALSE,
          "extra uninit is a no-op");

    check_hr(gdkhost_xgame_runtime_initialize(), GDKHOST_S_OK,
             "initialize after uninitialize");
    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_TRUE,
          "reinitialised runtime is live");
    gdkhost_xgame_runtime_uninitialize();

    check_hr(gdkhost_xgame_runtime_initialize_ex(NULL), GDKHOST_S_OK,
             "initialize_ex(NULL) uses defaults");
    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check_hr(gdkhost_xgame_runtime_get_info(&info), GDKHOST_S_OK,
             "get_info after default options init");
    check(info.options_received == 0u,
          "NULL options are not recorded as supplied");
    gdkhost_xgame_runtime_uninitialize();

    memset(&options, 0, sizeof options);
    options.struct_size = (uint32_t)sizeof options;
    options.version = GDKHOST_XGAME_RUNTIME_OPTIONS_VERSION;
    options.flags = 0x80000001u;
    options.reserved[0] = 0x0123456789ABCDEFull;
    g_saw_flags_log = 0;
    g_saw_reserved_log = 0;
    gdkhost_set_log(capture_log);
    check_hr(gdkhost_xgame_runtime_initialize_ex(&options), GDKHOST_S_OK,
             "initialize_ex preserves unknown flags/reserved");
    gdkhost_set_log(NULL);
    check(g_saw_flags_log != 0, "unknown flags are logged");
    check(g_saw_reserved_log != 0, "unknown reserved words are logged");
    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check_hr(gdkhost_xgame_runtime_get_info(&info), GDKHOST_S_OK,
             "get_info after explicit options");
    check(info.options_received == 1u && info.options_flags == 0x80000001u,
          "unknown flags preserved, not interpreted");
    check(info.options_reserved[0] == 0x0123456789ABCDEFull,
          "unknown reserved words preserved");
    gdkhost_xgame_runtime_uninitialize();

    memset(&options, 0, sizeof options);
    options.struct_size = (uint32_t)(sizeof options - 4u);
    options.version = GDKHOST_XGAME_RUNTIME_OPTIONS_VERSION;
    check_hr(gdkhost_xgame_runtime_initialize_ex(&options),
             GDKHOST_E_INVALIDARG, "short options struct rejected");
    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_FALSE,
          "failed short options init did not acquire a reference");

    memset(&options, 0, sizeof options);
    options.struct_size = (uint32_t)sizeof options;
    options.version = 99u;
    check_hr(gdkhost_xgame_runtime_initialize_ex(&options),
             GDKHOST_E_INVALIDARG, "unknown options version rejected");
    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_FALSE,
          "failed version init did not acquire a reference");

    memset(&options, 0, sizeof options);
    options.struct_size = (uint32_t)(sizeof options + 16u);
    options.version = 0u;
    check_hr(gdkhost_xgame_runtime_initialize_ex(&options), GDKHOST_S_OK,
             "larger options struct accepted");
    gdkhost_xgame_runtime_uninitialize();

    memset(&info, 0, sizeof info);
    info.struct_size = 4u;
    check_hr(gdkhost_xgame_runtime_get_info(&info), GDKHOST_E_INVALIDARG,
             "get_info rejects a short struct");
    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    info.version = 99u;
    check_hr(gdkhost_xgame_runtime_get_info(&info), GDKHOST_E_INVALIDARG,
             "get_info rejects an unknown version");
}

typedef struct thread_ctx {
    LONG failures;
} thread_ctx;

static DWORD WINAPI runtime_worker(void* parameter)
{
    thread_ctx* ctx = (thread_ctx*)parameter;
    int i;

    for (i = 0; i < 100; ++i) {
        if (gdkhost_xgame_runtime_initialize() != GDKHOST_S_OK) {
            InterlockedIncrement(&ctx->failures);
        }
        if (gdkhost_xgame_event_emit("thread", "x") != GDKHOST_S_OK) {
            InterlockedIncrement(&ctx->failures);
        }
        gdkhost_xgame_runtime_uninitialize();
    }
    return 0;
}

static void test_threads(void)
{
    thread_ctx ctx;
    HANDLE threads[4];
    DWORD wait_result = WAIT_FAILED;
    int all_created = 1;
    int i;

    printf("\n[xgameruntime] concurrent lifetime and event log\n");
    reset_runtime();
    memset(&ctx, 0, sizeof ctx);
    for (i = 0; i < 4; ++i) threads[i] = NULL;

    for (i = 0; i < 4; ++i) {
        threads[i] = CreateThread(NULL, 0, runtime_worker, &ctx, 0, NULL);
        check(threads[i] != NULL, "runtime worker thread created");
        if (!threads[i]) all_created = 0;
    }

    if (all_created) {
        wait_result = WaitForMultipleObjects(4, threads, TRUE, 60000);
    }
    check(wait_result == WAIT_OBJECT_0, "all runtime workers completed");
    check(ctx.failures == 0, "workers saw no initialize/event failure");
    for (i = 0; i < 4; ++i) {
        if (threads[i]) CloseHandle(threads[i]);
    }

    check(gdkhost_xgame_runtime_is_initialized() == GDKHOST_FALSE,
          "balanced concurrent init/uninit returns to zero");
    check(gdkhost_xgame_event_count(NULL) == GDKHOST_E_POINTER,
          "event count rejects NULL after the stress run");
}

static void test_title_id(void)
{
    uint32_t title_id = 0;

    printf("\n[xgameruntime] port-owned title id\n");
    reset_runtime();

    check_hr(gdkhost_xgame_get_xbox_title_id(NULL), GDKHOST_E_POINTER,
             "title id NULL out is E_POINTER");
    check_hr(gdkhost_xgame_get_xbox_title_id(&title_id), GDKHOST_S_OK,
             "get synthetic title id");
    check(title_id == GDKHOST_XGAME_SYNTHETIC_TITLE_ID,
          "synthetic title id is the documented constant");
    check(title_id != GDKHOST_XGAME_RETAIL_TITLE_ID,
          "title id is not the retail 7952987A");

    check_hr(gdkhost_xgame_set_xbox_title_id(GDKHOST_XGAME_RETAIL_TITLE_ID),
             GDKHOST_E_INVALIDARG, "retail title id is refused");
    check_hr(gdkhost_xgame_get_xbox_title_id(&title_id), GDKHOST_S_OK,
             "title id after refused retail id");
    check(title_id == GDKHOST_XGAME_SYNTHETIC_TITLE_ID,
          "refused retail id left the title id unchanged");

    check_hr(gdkhost_xgame_set_xbox_title_id(0u), GDKHOST_E_INVALIDARG,
             "zero title id is refused");
    check_hr(gdkhost_xgame_set_xbox_title_id(0x12345678u), GDKHOST_S_OK,
             "custom title id accepted");
    check_hr(gdkhost_xgame_get_xbox_title_id(&title_id), GDKHOST_S_OK,
             "get custom title id");
    check(title_id == 0x12345678u, "custom title id returned");

    check_hr(gdkhost_xgame_runtime_initialize(), GDKHOST_S_OK,
             "initialise before releasing the custom title id");
    gdkhost_xgame_runtime_uninitialize();
    check_hr(gdkhost_xgame_get_xbox_title_id(&title_id), GDKHOST_S_OK,
             "get title id after uninit");
    check(title_id == GDKHOST_XGAME_SYNTHETIC_TITLE_ID,
          "uninit restores the synthetic title id");
}

static void test_analytics(void)
{
    struct guarded {
        gdkhost_xsystem_analytics_info info;
        unsigned char guard[16];
    } g;
    gdkhost_xsystem_analytics_info info;

    printf("\n[xgameruntime] host analytics (never Scarlett)\n");
    reset_runtime();

    check_hr(gdkhost_xsystem_get_analytics_info(NULL), GDKHOST_E_POINTER,
             "analytics NULL is E_POINTER");

    memset(&g, 0xCD, sizeof g);
    g.info.struct_size = (uint32_t)(sizeof g.info + 8u);
    g.info.version = GDKHOST_XSYSTEM_ANALYTICS_INFO_VERSION;
    check_hr(gdkhost_xsystem_get_analytics_info(&g.info), GDKHOST_S_OK,
             "analytics fills host data");
    check(g.info.struct_size == (uint32_t)sizeof g.info,
          "analytics reports the host struct size");
    check(g.guard[0] == 0xCDu && g.guard[15] == 0xCDu,
          "larger analytics struct tail is untouched");
    check(g.info.device_type == GDKHOST_XSYSTEM_DEVICE_TYPE_PC,
          "device type is PC");
    check(g.info.device_type != GDKHOST_XSYSTEM_DEVICE_TYPE_SCARLETT,
          "device type is not Scarlett");
    check(g.info.is_console == 0u, "is_console is zero");
    check(g.info.is_scarlett == 0u, "is_scarlett is zero");
    check(g.info.os_version[0] != '\0', "host OS version string is populated");
    check(strcmp(g.info.sandbox_id, "PC") == 0,
          "sandbox is the host, not an Xbox sandbox");
    check(g.info.device_id[0] != '\0', "host device id is populated");
    check(strcmp(g.info.architecture, "unknown") != 0,
          "host architecture is known");

    memset(&info, 0, sizeof info);
    info.struct_size = 0u;
    info.version = 0u;
    check_hr(gdkhost_xsystem_get_analytics_info(&info), GDKHOST_S_OK,
             "zero struct_size/version means current");
    check(info.struct_size == (uint32_t)sizeof info,
          "zero-size call reports the host size");

    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    info.version = 99u;
    check_hr(gdkhost_xsystem_get_analytics_info(&info), GDKHOST_E_INVALIDARG,
             "analytics rejects an unknown version");

    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)(sizeof info - 1u);
    check_hr(gdkhost_xsystem_get_analytics_info(&info), GDKHOST_E_INVALIDARG,
             "analytics rejects a short struct");
}

static void test_log(void)
{
    gdkhost_xgame_log_stats stats;
    gdkhost_xgame_log_entry entry;
    uint64_t count = 0;
    int i;

    printf("\n[xgameruntime] local error/event ring buffer\n");
    reset_runtime();

    check_hr(gdkhost_xgame_log_stats_get(NULL), GDKHOST_E_POINTER,
             "log stats NULL is E_POINTER");
    memset(&stats, 0, sizeof stats);
    stats.struct_size = (uint32_t)sizeof stats;
    stats.version = GDKHOST_XGAME_LOG_STATS_VERSION;
    check_hr(gdkhost_xgame_log_stats_get(&stats), GDKHOST_S_OK,
             "log stats available");
    check(stats.capacity == GDKHOST_XGAME_LOG_CAPACITY && stats.count == 0u &&
          stats.total == 0u,
          "log starts empty with the documented capacity");

    gdkhost_xerror_report(0x80004005, "first");
    check_hr(gdkhost_xerror_report_count(&count), GDKHOST_S_OK,
             "error count readable");
    check(count == 1u, "one error reported");
    gdkhost_xerror_report(0x80070057, NULL);
    check_hr(gdkhost_xerror_report_count(&count), GDKHOST_S_OK,
             "error count after NULL context");
    check(count == 2u, "NULL context is safe");

    check_hr(gdkhost_xerror_report_count(NULL), GDKHOST_E_POINTER,
             "error count NULL is E_POINTER");
    check_hr(gdkhost_xgame_event_emit(NULL, "x"), GDKHOST_E_POINTER,
             "event with NULL name is E_POINTER");
    check_hr(gdkhost_xgame_telemetry_event(NULL, NULL), GDKHOST_E_POINTER,
             "telemetry with NULL name is E_POINTER");
    check_hr(gdkhost_xgame_event_count(&count), GDKHOST_S_OK,
             "event count readable");
    check(count == 0u, "rejected event was not recorded");

    check_hr(gdkhost_xgame_event_emit("evt", "payload"), GDKHOST_S_OK,
             "event recorded");
    check_hr(gdkhost_xgame_telemetry_event("tel", NULL), GDKHOST_S_OK,
             "telemetry alias recorded");
    check_hr(gdkhost_xgame_event_count(&count), GDKHOST_S_OK,
             "event count after two events");
    check(count == 2u, "two events recorded");

    check_hr(gdkhost_xgame_log_get(0, &entry), GDKHOST_S_OK,
             "oldest log entry readable");
    check(entry.kind == GDKHOST_XGAME_LOG_KIND_ERROR &&
          entry.sequence == 1u && strcmp(entry.detail, "first") == 0,
          "oldest entry is the first error");
    check_hr(gdkhost_xgame_log_get(1, &entry), GDKHOST_S_OK,
             "second log entry readable");
    check(strcmp(entry.detail, "(null context)") == 0,
          "NULL context is stored explicitly");
    check_hr(gdkhost_xgame_log_get(2, &entry), GDKHOST_S_OK,
             "third log entry readable");
    check(entry.kind == GDKHOST_XGAME_LOG_KIND_EVENT &&
          strcmp(entry.name, "evt") == 0 &&
          strcmp(entry.detail, "payload") == 0,
          "event name and payload are local");
    check_hr(gdkhost_xgame_log_get(3, &entry), GDKHOST_S_OK,
             "fourth log entry readable");
    check(strcmp(entry.name, "tel") == 0 && entry.detail[0] == '\0',
          "NULL payload stored as an empty string");

    check_hr(gdkhost_xgame_log_get(
                 (uint32_t)GDKHOST_XGAME_LOG_CAPACITY + 10u, &entry),
             GDKHOST_S_FALSE, "out-of-range log index returns S_FALSE");
    check_hr(gdkhost_xgame_log_get(0, NULL), GDKHOST_E_POINTER,
             "log entry NULL is E_POINTER");

    memset(&stats, 0, sizeof stats);
    stats.struct_size = (uint32_t)sizeof stats;
    check_hr(gdkhost_xgame_log_stats_get(&stats), GDKHOST_S_OK,
             "log stats after four entries");
    check(stats.total == 4u && stats.count == 4u &&
          stats.error_reports == 2u && stats.events == 2u &&
          stats.evicted == 0u,
          "log counters match recorded kinds");

    {
        int bulk_ok = 1;
        for (i = 0; i < 200; ++i) {
            if (gdkhost_xgame_event_emit("bulk", "x") != GDKHOST_S_OK) {
                bulk_ok = 0;
            }
        }
        check(bulk_ok, "200 bulk events recorded");
    }
    memset(&stats, 0, sizeof stats);
    stats.struct_size = (uint32_t)sizeof stats;
    check_hr(gdkhost_xgame_log_stats_get(&stats), GDKHOST_S_OK,
             "log stats after overflow");
    check(stats.total == 204u, "total counts every event");
    check(stats.count == GDKHOST_XGAME_LOG_CAPACITY,
          "ring retains only the documented capacity");
    check(stats.evicted == 204u - GDKHOST_XGAME_LOG_CAPACITY,
          "eviction counter is exact");
    check_hr(gdkhost_xgame_log_get(
                 (uint32_t)GDKHOST_XGAME_LOG_CAPACITY - 1u, &entry),
             GDKHOST_S_OK, "newest retained entry readable");
    check(strcmp(entry.name, "bulk") == 0, "newest entry is the last bulk event");

    gdkhost_xgame_log_clear();
    memset(&stats, 0, sizeof stats);
    stats.struct_size = (uint32_t)sizeof stats;
    check_hr(gdkhost_xgame_log_stats_get(&stats), GDKHOST_S_OK,
             "log stats after clear");
    check(stats.count == 0u && stats.total == 0u &&
          stats.error_reports == 0u && stats.events == 0u,
          "clear resets retained entries and counters");

    memset(&stats, 0, sizeof stats);
    stats.struct_size = 4u;
    check_hr(gdkhost_xgame_log_stats_get(&stats), GDKHOST_E_INVALIDARG,
             "log stats rejects a short struct");
    memset(&stats, 0, sizeof stats);
    stats.struct_size = (uint32_t)sizeof stats;
    stats.version = 99u;
    check_hr(gdkhost_xgame_log_stats_get(&stats), GDKHOST_E_INVALIDARG,
             "log stats rejects an unknown version");
}

static void test_mount(void)
{
    gdkhost_xpackage_mount_handle* handles[GDKHOST_XPACKAGE_MAX_MOUNTS];
    gdkhost_xpackage_mount_handle* mount = NULL;
    gdkhost_xpackage_mount_handle* first = NULL;
    gdkhost_xpackage_mount_handle* second = NULL;
    wchar_t temp_wide[MAX_PATH];
    char temp_utf8[GDKHOST_XPACKAGE_MAX_PATH];
    char missing[GDKHOST_XPACKAGE_MAX_PATH];
    char path[GDKHOST_XPACKAGE_MAX_PATH];
    gdkhost_size used = 0;
    uint32_t count = 0;
    uint32_t i;
    int have_temp;

    printf("\n[xgameruntime] local-directory package mounts\n");
    reset_runtime();

    check_hr(gdkhost_xpackage_mount("pkg", &mount), GDKHOST_E_NOTINITIALIZED,
             "mount before init is E_NOTINITIALIZED");
    check(mount == NULL, "failed pre-init mount leaves the handle NULL");
    check_hr(gdkhost_xpackage_mount_root("pkg", "C:\\", &mount),
             GDKHOST_E_NOTINITIALIZED,
             "mount_root before init is E_NOTINITIALIZED");

    have_temp = make_temp_dir(temp_wide,
                              sizeof temp_wide / sizeof temp_wide[0]) &&
                wide_to_utf8(temp_wide, temp_utf8, sizeof temp_utf8);
    check(have_temp, "temporary local directory created");
    if (!have_temp) return;

    make_missing_path(temp_utf8, missing, sizeof missing);

    check_hr(gdkhost_xgame_runtime_initialize(), GDKHOST_S_OK,
             "mount test runtime initialised");
    check_hr(gdkhost_xpackage_mount("pkg", &mount), GDKHOST_E_FAIL,
             "mount without a configured root is E_FAIL");
    check(mount == NULL, "no-root mount leaves the handle NULL");

    check_hr(gdkhost_xgame_set_content_root(NULL), GDKHOST_E_POINTER,
             "content root NULL is E_POINTER");
    check_hr(gdkhost_xgame_set_content_root("relative\\path"),
             GDKHOST_E_INVALIDARG, "relative content root rejected");
    check_hr(gdkhost_xgame_set_content_root("C:\\foo\\..\\bar"),
             GDKHOST_E_INVALIDARG, "traversal content root rejected");
    check_hr(gdkhost_xgame_set_content_root("\\\\server\\share"),
             GDKHOST_E_INVALIDARG, "UNC content root rejected (no network)");
    check_hr(gdkhost_xgame_set_content_root("\\\\.\\C:\\"),
             GDKHOST_E_INVALIDARG, "device content root rejected");
    check_hr(gdkhost_xgame_set_content_root(missing),
             GDKHOST_E_HOST_MISSING, "missing content root rejected");
    check(gdkhost_xgame_get_content_root() == NULL,
          "failed content-root set left no root");

    check_hr(gdkhost_xgame_set_content_root(temp_utf8), GDKHOST_S_OK,
             "valid local content root accepted");
    check(gdkhost_xgame_get_content_root() != NULL,
          "content root getter returns a path");
    check(_stricmp(gdkhost_xgame_get_content_root(), temp_utf8) == 0,
          "content root is the supplied directory");

    check_hr(gdkhost_xpackage_mount(NULL, &mount), GDKHOST_E_INVALIDARG,
             "NULL package identifier rejected");
    check_hr(gdkhost_xpackage_mount("pkg", NULL), GDKHOST_E_POINTER,
             "NULL out handle is E_POINTER");
    check_hr(gdkhost_xpackage_mount("..", &mount), GDKHOST_E_INVALIDARG,
             "traversal identifier rejected");
    check_hr(gdkhost_xpackage_mount("a/../b", &mount), GDKHOST_E_INVALIDARG,
             "nested traversal identifier rejected");
    check_hr(gdkhost_xpackage_mount("C:\\absolute", &mount),
             GDKHOST_E_INVALIDARG, "absolute identifier rejected");

    check_hr(gdkhost_xpackage_mount("pkg/sub", &mount), GDKHOST_S_OK,
             "identifier with a safe separator accepted");
    if (mount) {
        check_hr(gdkhost_xpackage_get_mount_path_ex(mount, sizeof path, path,
                                                 &used),
                 GDKHOST_S_OK, "separator mount path readable");
        gdkhost_xpackage_unmount(mount);
        check(1, "unmount of a separator-identifier mount");
    }
    mount = NULL;

    check_hr(gdkhost_xpackage_mount("pkg", &mount), GDKHOST_S_OK,
             "valid mount");
    check(mount != NULL, "valid mount returns a handle");
    check_hr(gdkhost_xpackage_get_mount_count(&count), GDKHOST_S_OK,
             "mount count readable");
    check(count == 1u, "one active mount");
    check_hr(gdkhost_xpackage_get_mount_count(NULL), GDKHOST_E_POINTER,
             "mount count NULL is E_POINTER");

    {
        int foreign = 0;
        gdkhost_xpackage_unmount((gdkhost_xpackage_mount_handle*)&foreign);
        check(1, "foreign handle unmount is safe");
        check_hr(gdkhost_xpackage_get_mount_path_ex(
                     (gdkhost_xpackage_mount_handle*)&foreign,
                     sizeof path, path, &used),
                 GDKHOST_E_INVALIDARG, "foreign handle path lookup rejected");
    }

    check_hr(gdkhost_xpackage_get_mount_path_ex(NULL, 0, NULL, &used),
             GDKHOST_E_INVALIDARG, "NULL handle in get_mount_path rejected");
    check_hr(gdkhost_xpackage_get_mount_path_ex(mount, 0, NULL, NULL),
             GDKHOST_E_POINTER, "NULL used pointer is E_POINTER");

    used = 0;
    check_hr(gdkhost_xpackage_get_mount_path_ex(mount, 0, NULL, &used),
             GDKHOST_S_OK, "path-size query succeeds");
    check(used == strlen(temp_utf8) + 1u,
          "path-size query includes the terminating NUL");
    check_hr(gdkhost_xpackage_get_mount_path_ex(mount, 0, path, &used),
             GDKHOST_E_INVALIDARG, "NULL path with non-zero size is invalid");
    check_hr(gdkhost_xpackage_get_mount_path_ex(mount, 1, path, &used),
             GDKHOST_E_INVALIDARG, "short path buffer is invalid");
    check(used == strlen(temp_utf8) + 1u,
          "short-buffer failure reports the required size");
    check_hr(gdkhost_xpackage_get_mount_path_ex(mount, sizeof path, path, &used),
             GDKHOST_S_OK, "mount path copied");
    check(used == strlen(temp_utf8), "used excludes the NUL");
    check(strcmp(path, temp_utf8) == 0, "mount path equals the content root");

    gdkhost_xpackage_unmount(mount);
    check_hr(gdkhost_xpackage_get_mount_path_ex(mount, sizeof path, path, &used),
             GDKHOST_E_INVALIDARG, "unmounted handle is invalid");
    gdkhost_xpackage_unmount(mount);
    gdkhost_xpackage_unmount(NULL);
    check_hr(gdkhost_xpackage_get_mount_count(&count), GDKHOST_S_OK,
             "mount count after double/NULL unmount");
    check(count == 0u, "double and NULL unmount are no-ops");

    /* Table exhaustion is bounded and honest. */
    for (i = 0; i < GDKHOST_XPACKAGE_MAX_MOUNTS; ++i) {
        char identifier[64];
        (void)snprintf(identifier, sizeof identifier, "pkg-%u",
                       (unsigned int)i);
        handles[i] = NULL;
        check_hr(gdkhost_xpackage_mount(identifier, &handles[i]), GDKHOST_S_OK,
                 "table slot mount");
        check(handles[i] != NULL, "table slot handle");
    }
    mount = NULL;
    check_hr(gdkhost_xpackage_mount("overflow", &mount), GDKHOST_E_OUTOFMEMORY,
             "mount table exhaustion is E_OUTOFMEMORY");
    check(mount == NULL, "exhausted mount leaves the handle NULL");
    for (i = 0; i < GDKHOST_XPACKAGE_MAX_MOUNTS; ++i) {
        gdkhost_xpackage_unmount(handles[i]);
    }
    check_hr(gdkhost_xpackage_get_mount_count(&count), GDKHOST_S_OK,
             "mount count after table drain");
    check(count == 0u, "table drain releases every slot");

    /* A stale handle must not address a newer mount. */
    check_hr(gdkhost_xpackage_mount("first", &first), GDKHOST_S_OK,
             "stale-handle first mount");
    gdkhost_xpackage_unmount(first);
    check_hr(gdkhost_xpackage_mount("second", &second), GDKHOST_S_OK,
             "stale-handle second mount");
    check_hr(gdkhost_xpackage_get_mount_path_ex(first, sizeof path, path, &used),
             GDKHOST_E_INVALIDARG, "stale handle rejected");
    check_hr(gdkhost_xpackage_get_mount_path_ex(second, sizeof path, path, &used),
             GDKHOST_S_OK, "new handle remains valid");
    gdkhost_xpackage_unmount(second);

    /* Explicit root form. */
    mount = NULL;
    check_hr(gdkhost_xpackage_mount_root("pkg", NULL, &mount),
             GDKHOST_E_POINTER, "mount_root NULL root is E_POINTER");
    check_hr(gdkhost_xpackage_mount_root(NULL, temp_utf8, &mount),
             GDKHOST_E_POINTER, "mount_root NULL identifier is E_POINTER");
    check_hr(gdkhost_xpackage_mount_root("pkg", temp_utf8, NULL),
             GDKHOST_E_POINTER, "mount_root NULL out is E_POINTER");
    check_hr(gdkhost_xpackage_mount_root("..", temp_utf8, &mount),
             GDKHOST_E_INVALIDARG, "mount_root traversal identifier rejected");
    check_hr(gdkhost_xpackage_mount_root("pkg", missing, &mount),
             GDKHOST_E_HOST_MISSING, "mount_root missing directory rejected");
    check_hr(gdkhost_xpackage_mount_root("pkg", "C:\\foo\\..\\bar", &mount),
             GDKHOST_E_INVALIDARG, "mount_root traversal rejected");
    check_hr(gdkhost_xpackage_mount_root("pkg", "\\\\server\\share", &mount),
             GDKHOST_E_INVALIDARG, "mount_root UNC rejected");
    check_hr(gdkhost_xpackage_mount_root("pkg", temp_utf8, &mount),
             GDKHOST_S_OK, "mount_root valid directory accepted");
    if (mount) {
        check_hr(gdkhost_xpackage_get_mount_path_ex(mount, sizeof path, path,
                                                 &used),
                 GDKHOST_S_OK, "mount_root path readable");
        check(strcmp(path, temp_utf8) == 0,
              "mount_root path is the supplied directory");
        gdkhost_xpackage_unmount(mount);
    }

    /* A configured root that disappears is revalidated at mount time. */
    RemoveDirectoryW(temp_wide);
    mount = NULL;
    check_hr(gdkhost_xpackage_mount("gone", &mount), GDKHOST_E_HOST_MISSING,
             "mount revalidates a removed content root");
    check(mount == NULL, "removed-root mount leaves the handle NULL");
    check(CreateDirectoryW(temp_wide, NULL) != 0,
          "temporary local directory recreated");

    /* Uninitialize drops the content root and every mount. */
    mount = NULL;
    check_hr(gdkhost_xpackage_mount("live", &mount), GDKHOST_S_OK,
             "mount before final uninit");
    gdkhost_xgame_runtime_uninitialize();
    check(gdkhost_xgame_get_content_root() == NULL,
          "final uninit forgets the content root");
    check_hr(gdkhost_xpackage_get_mount_count(&count), GDKHOST_S_OK,
             "mount count after final uninit");
    check(count == 0u, "final uninit unmounts every package");
    check_hr(gdkhost_xpackage_get_mount_path_ex(mount, sizeof path, path, &used),
             GDKHOST_E_INVALIDARG, "handle after final uninit is invalid");
    mount = NULL;
    check_hr(gdkhost_xpackage_mount("after", &mount),
             GDKHOST_E_NOTINITIALIZED, "mount after final uninit is refused");

    RemoveDirectoryW(temp_wide);
}

static int g_feature_callbacks = 0;

static gdkhost_bool GDKHOST_CALL feature_callback(
    void* context, const gdkhost_xpackage_feature* feature)
{
    (void)context;
    (void)feature;
    g_feature_callbacks++;
    return GDKHOST_TRUE;
}

static void test_package_layout_queries(void)
{
    wchar_t temp_wide[MAX_PATH];
    char temp_utf8[GDKHOST_XPACKAGE_MAX_PATH];
    char path[GDKHOST_XPACKAGE_MAX_PATH];
    char guarded[8];
    gdkhost_xpackage_mount_handle* mount = NULL;
    gdkhost_xpackage_chunk_selector selectors[2];
    gdkhost_size path_size = 0;
    uint32_t availability = 0xFFFFFFFFu;
    uint32_t count = 0;
    int have_temp;

    printf("\n[xgameruntime] exact package-layout queries\n");
    reset_runtime();
    have_temp = make_temp_dir(temp_wide,
                              sizeof temp_wide / sizeof temp_wide[0]) &&
                wide_to_utf8(temp_wide, temp_utf8, sizeof temp_utf8);
    check(have_temp, "layout-query temporary directory created");
    if (!have_temp) return;

    check_hr(gdkhost_xgame_runtime_initialize(), GDKHOST_S_OK,
             "layout-query runtime initialised");
    check_hr(gdkhost_xpackage_mount_root("layout", temp_utf8, &mount),
             GDKHOST_S_OK, "layout-query mount");
    if (!mount) {
        gdkhost_xgame_runtime_uninitialize();
        RemoveDirectoryW(temp_wide);
        return;
    }

    check_hr(gdkhost_xpackage_get_mount_path_size(NULL, &path_size),
             GDKHOST_E_INVALIDARG, "path size rejects a NULL handle");
    check_hr(gdkhost_xpackage_get_mount_path_size(mount, NULL),
             GDKHOST_E_POINTER, "path size rejects a NULL out pointer");
    path_size = 0;
    check_hr(gdkhost_xpackage_get_mount_path_size(mount, &path_size),
             GDKHOST_S_OK, "exact path size query");
    check(path_size == strlen(temp_utf8) + 1u,
          "exact path size includes the terminating NUL");

    memset(path, 0, sizeof path);
    check_hr(gdkhost_xpackage_get_mount_path(mount, path_size, path),
             GDKHOST_S_OK, "exact three-argument get_mount_path");
    check(strcmp(path, temp_utf8) == 0,
          "exact get_mount_path returns the mount path");

    memset(guarded, 0x5A, sizeof guarded);
    check_hr(gdkhost_xpackage_get_mount_path(mount, path_size - 1u, guarded),
             GDKHOST_E_INVALIDARG, "short exact path buffer is E_INVALIDARG");
    check(guarded[0] == 0x5A && guarded[7] == 0x5A,
          "short path failure wrote nothing");
    check_hr(gdkhost_xpackage_get_mount_path(mount, path_size, NULL),
             GDKHOST_E_POINTER, "exact path NULL buffer is E_POINTER");
    check_hr(gdkhost_xpackage_get_mount_path(NULL, path_size, path),
             GDKHOST_E_INVALIDARG, "exact path NULL handle is E_INVALIDARG");

    /* XPackageGetUserLocale. */
    check_hr(gdkhost_xpackage_get_user_locale(0, NULL), GDKHOST_E_POINTER,
             "user locale NULL buffer is E_POINTER");
    check_hr(gdkhost_xpackage_get_user_locale(0, path), GDKHOST_E_INVALIDARG,
             "user locale zero size is E_INVALIDARG");
    check_hr(gdkhost_xpackage_get_user_locale(2, path), GDKHOST_E_INVALIDARG,
             "user locale short buffer is E_INVALIDARG");
    memset(path, 0, sizeof path);
    check_hr(gdkhost_xpackage_get_user_locale(sizeof path, path), GDKHOST_S_OK,
             "user locale returns the host locale");
    check(path[0] != '\0', "user locale is non-empty");

    /* XPackageEnumerateFeatures: a local directory has zero features. */
    check_hr(gdkhost_xpackage_enumerate_features(NULL, NULL, feature_callback),
             GDKHOST_E_INVALIDARG, "enumerate features NULL id is E_INVALIDARG");
    check_hr(gdkhost_xpackage_enumerate_features("layout", NULL, NULL),
             GDKHOST_E_POINTER, "enumerate features NULL callback is E_POINTER");
    g_feature_callbacks = 0;
    check_hr(gdkhost_xpackage_enumerate_features("layout", NULL,
                                                 feature_callback),
             GDKHOST_S_OK, "enumerate features succeeds for a local mount");
    check(g_feature_callbacks == 0,
          "a local-directory mount enumerates zero features");

    /* XPackageFindChunkAvailability: local content is Ready. */
    check_hr(gdkhost_xpackage_find_chunk_availability("layout", 0, NULL, NULL),
             GDKHOST_E_POINTER, "chunk availability NULL out is E_POINTER");
    check_hr(gdkhost_xpackage_find_chunk_availability(NULL, 0, NULL,
                                                      &availability),
             GDKHOST_E_INVALIDARG, "chunk availability NULL id is E_INVALIDARG");
    check_hr(gdkhost_xpackage_find_chunk_availability("layout", 1, NULL,
                                                      &availability),
             GDKHOST_E_INVALIDARG, "chunk availability NULL selectors is invalid");
    memset(selectors, 0, sizeof selectors);
    selectors[0].type = GDKHOST_XPACKAGE_SELECTOR_LANGUAGE;
    selectors[0].u.language = "en-US";
    availability = 0xFFFFFFFFu;
    check_hr(gdkhost_xpackage_find_chunk_availability("layout", 1, selectors,
                                                      &availability),
             GDKHOST_S_OK, "language selector availability");
    check(availability == GDKHOST_XPACKAGE_AVAILABILITY_READY,
          "local content is Ready");
    selectors[0].u.language = NULL;
    availability = 0xFFFFFFFFu;
    check_hr(gdkhost_xpackage_find_chunk_availability("layout", 1, selectors,
                                                      &availability),
             GDKHOST_E_INVALIDARG, "NULL language value is refused");
    check(availability == 0xFFFFFFFFu,
          "refused selector wrote no availability");
    selectors[0].type = 99u;
    check_hr(gdkhost_xpackage_find_chunk_availability("layout", 1, selectors,
                                                      &availability),
             GDKHOST_E_INVALIDARG, "unknown selector type is refused");
    selectors[0].type = GDKHOST_XPACKAGE_SELECTOR_CHUNK;
    selectors[0].u.chunk_id = 1001u;
    check_hr(gdkhost_xpackage_find_chunk_availability("layout", 1, selectors,
                                                      &availability),
             GDKHOST_S_OK, "chunk selector availability");
    check(availability == GDKHOST_XPACKAGE_AVAILABILITY_READY,
          "chunk selector is Ready");

    /* The public close name unmounts exactly like gdkhost_xpackage_unmount. */
    gdkhost_xpackage_close_mount_handle(mount);
    check_hr(gdkhost_xpackage_get_mount_count(&count), GDKHOST_S_OK,
             "mount count after XPackageCloseMountHandle");
    check(count == 0u, "XPackageCloseMountHandle unmounts the handle");
    check_hr(gdkhost_xpackage_get_mount_path_size(mount, &path_size),
             GDKHOST_E_INVALIDARG, "closed handle has no path size");

    gdkhost_xgame_runtime_uninitialize();
    RemoveDirectoryW(temp_wide);
}

/* ABI-shape checks for the two XGameRuntime entries promoted to abi="exact"
 * (XSystemGetAnalyticsInfo and XGameEventWrite).  These assert the exact
 * public structure layout and the x64 register contract, not just behaviour. */
typedef gdkhost_xsystem_analytics_info_exact* (GDKHOST_CALL* analytics_sret_fn)(
    gdkhost_xsystem_analytics_info_exact*);
typedef long (GDKHOST_CALL* event_write_fn)(
    void*, const char*, const char*, const char*, const char*, const char*);

static void test_exact_abi(void)
{
    gdkhost_xsystem_analytics_info_exact buf;
    gdkhost_xsystem_analytics_info_exact ret;
    gdkhost_xsystem_analytics_info_exact* sret;
    analytics_sret_fn analytics;
    event_write_fn write;
    uint64_t count = 0;

    printf("\n[xgameruntime] exact ABI: XSystemGetAnalyticsInfo / XGameEventWrite\n");

    /* Public XVersion: 8 bytes, four uint16 at 0/2/4/6. */
    check(sizeof(gdkhost_xversion) == 8u, "XVersion is 8 bytes");
    check(offsetof(gdkhost_xversion, major) == 0u, "XVersion.major at +0x00");
    check(offsetof(gdkhost_xversion, minor) == 2u, "XVersion.minor at +0x02");
    check(offsetof(gdkhost_xversion, build) == 4u, "XVersion.build at +0x04");
    check(offsetof(gdkhost_xversion, revision) == 6u, "XVersion.revision at +0x06");

    /* Public XSystemAnalyticsInfo: 0x90 bytes. */
    check(sizeof(gdkhost_xsystem_analytics_info_exact) ==
              GDKHOST_XSYSTEM_ANALYTICS_INFO_EXACT_SIZE,
          "XSystemAnalyticsInfo is 0x90 bytes");
    check(sizeof(gdkhost_xsystem_analytics_info_exact) == 0x90u,
          "XSystemAnalyticsInfo size matches the public struct");
    check(offsetof(gdkhost_xsystem_analytics_info_exact, os_version) == 0x00u,
          "osVersion at +0x00");
    check(offsetof(gdkhost_xsystem_analytics_info_exact, hosting_os_version) ==
              0x08u, "hostingOsVersion at +0x08");
    check(offsetof(gdkhost_xsystem_analytics_info_exact, family) == 0x10u,
          "family[64] at +0x10");
    check(offsetof(gdkhost_xsystem_analytics_info_exact, form) == 0x50u,
          "form[64] at +0x50");

    /* The console prototype has no parameters and returns by value.  On x64
     * that lowers to a hidden result pointer in RCX and the same pointer in
     * RAX, so a call through this explicit sret form proves the register
     * contract a retail title uses. */
    memset(&buf, 0xCD, sizeof buf);
    sret = NULL;
    analytics = (analytics_sret_fn)(void*)&gdkhost_xsystem_get_analytics_info_exact;
    sret = analytics(&buf);
    check(sret == &buf, "analytics returns the hidden result pointer (RAX==RCX)");
    check(strcmp(buf.family, "Windows") == 0,
          "analytics family is the host family, not Xbox");
    check(strcmp(buf.form, "PC") == 0, "analytics form is PC, not a console");

    /* Direct by-value call, the form the header exposes. */
    memset(&ret, 0, sizeof ret);
    ret = gdkhost_xsystem_get_analytics_info_exact();
    check(strcmp(ret.family, "Windows") == 0 && strcmp(ret.form, "PC") == 0,
          "by-value analytics call fills the public struct");
    check(ret.os_version.major != 0u || ret.os_version.build != 0u,
          "by-value analytics carries a real OS version");

    /* XGameEventWrite: six pointer-sized arguments, HRESULT return. */
    reset_runtime();
    write = (event_write_fn)(void*)&gdkhost_xgame_event_write;
    check(write(NULL, "scid", "session", "evt", "{\"map\":1}",
                "{\"score\":2}") == GDKHOST_S_OK,
          "XGameEventWrite(user, scid, session, name, dims, meas) -> S_OK");
    check_hr(gdkhost_xgame_event_count(&count), GDKHOST_S_OK,
             "event count readable after XGameEventWrite");
    check(count == 1u, "XGameEventWrite recorded exactly one event");
    check(write(NULL, NULL, NULL, NULL, NULL, NULL) == GDKHOST_E_POINTER,
          "XGameEventWrite(NULL name) -> E_POINTER");
    check_hr(gdkhost_xgame_event_count(&count), GDKHOST_S_OK,
             "event count readable after refused write");
    check(count == 1u, "refused XGameEventWrite recorded nothing");
}

int main(void)
{
    printf("gdk-host %s XGameRuntime seam test\n", gdkhost_version());

    test_lifetime();
    test_threads();
    test_title_id();
    test_analytics();
    test_log();
    test_exact_abi();
    test_mount();
    test_package_layout_queries();

    printf("\n--- summary ---\n");
    printf("checks: %ld  failures: %ld\n", (long)g_checks, (long)g_failures);
    if (g_failures) {
        printf("RESULT: FAIL\n");
        return 1;
    }
    printf("RESULT: PASS\n");
    return 0;
}
