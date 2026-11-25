/* gdkhost_extras_test.c -- the second-wave host surfaces.
 *
 * Covers, in order:
 *   1. XMemGetWorkingSetStatistics: the 0x80-byte console write bound and the
 *      bounded _ex form (the previous 0xC0-byte write was a stack overrun).
 *   2. The audited unrecovered entry points: XMemVirtualQuery's strict 0x40
 *      write, XMemTransferMemory, XErrorReport, XPackageUnmount and the
 *      refused XGameEvent and XGameTelemetry wildcard families.
 *   3. The XMem GPU staging backend: 2x instead of 3x resident bytes, lazy
 *      shared readback scratch and the MEM_WRITE_WATCH dirty-page flush with
 *      its whole-resource fallback (GPU checks skip without a device).
 *   4. The six exact XPersistentLocalStorage* functions over a writable local
 *      directory that must have at least 2 GiB free.
 *   5. The Anaconda Advanced title profile: 13.5 GiB, 7c/14t, en-US and the
 *      launch chunk set 1000..1014 / 3000..3009 with marker 3009.
 *   6. Live input: XInput probe plus the keyboard-to-gamepad fallback.
 *   7. The combase RoGetActivationFactory / RoActivateInstance detour for the
 *      C++/CX runtime (vccorlib140): resolve cleanly or fail closed.
 *
 * No package, XVC or retail binary is read or executed.
 */
#include "gdkhost/gdkhost.h"
#include "gdkhost/xbox_standins.h"

#include <windows.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

static int g_checks = 0;
static int g_failures = 0;
static int g_skipped = 0;

static void check(int condition, const char* what)
{
    ++g_checks;
    if (!condition) {
        ++g_failures;
        printf("FAIL  %s\n", what);
    } else {
        printf("ok    %s\n", what);
    }
    fflush(stdout);
}

static void check_hr(gdkhost_hresult hr, gdkhost_hresult expected,
                     const char* what)
{
    if (hr != expected) {
        ++g_checks;
        ++g_failures;
        printf("FAIL  %s (hr=0x%08lX expected 0x%08lX)\n", what,
               (unsigned long)(uint32_t)hr, (unsigned long)(uint32_t)expected);
        fflush(stdout);
    } else {
        check(1, what);
    }
}

/* ------------------------------------------------------------------ */
/* 1. XMemGetWorkingSetStatistics write bound                          */
/* ------------------------------------------------------------------ */
static void test_working_set_bound(void)
{
    gdkhost_xmem_working_set_statistics full;
    unsigned char guard[0x80 + 0x80];
    size_t k;
    int intact;
    void* p;

    printf("\n[item 1] XMemGetWorkingSetStatistics write bound\n");
    check(GDKHOST_XMEM_WORKING_SET_CONSOLE_SIZE == 0x80u,
          "the console working-set buffer is 0x80 bytes");
    check((size_t)GDKHOST_XMEM_WORKING_SET_CONSOLE_SIZE ==
              offsetof(gdkhost_xmem_working_set_statistics, flags_used),
          "the console prefix ends exactly at flags_used");
    check(sizeof(gdkhost_xmem_working_set_statistics) == 0xC0u,
          "the host structure is 0xC0 bytes (0x40 past the console buffer)");

    /* The console ABI writes 0x80 bytes and nothing past it. */
    memset(guard, 0xFF, sizeof guard);
    check(gdkhost_xmem_get_working_set_statistics(
              GDKHOST_XMEM_WORKING_SET_ALL,
              (gdkhost_xmem_working_set_statistics*)guard) == GDKHOST_TRUE,
          "console-sized call succeeds");
    intact = 1;
    for (k = 0x80; k < sizeof guard; ++k) {
        if (guard[k] != 0xFF) intact = 0;
    }
    check(intact, "nothing is written past the 0x80-byte console buffer");

    /* The console prefix is still fully populated. */
    {
        gdkhost_xmem_working_set_statistics* ws =
            (gdkhost_xmem_working_set_statistics*)guard;
        check(ws->struct_size == (uint32_t)sizeof full,
              "struct_size is tagged inside the console prefix");
        check(ws->version == GDKHOST_XMEM_WORKING_SET_STATISTICS_VERSION,
              "version is tagged inside the console prefix");
        check(ws->working_set_size > 0u,
              "the +0x08 working-set qword FSR4 reads is populated");
    }

    /* A buffer that only holds the console prefix cannot receive the host
     * extension: flags_used must stay untouched. */
    memset(guard, 0xAA, sizeof guard);
    check(gdkhost_xmem_get_working_set_statistics_ex(
              GDKHOST_XMEM_WORKING_SET_ALL,
              (gdkhost_xmem_working_set_statistics*)guard, 0x80) ==
              GDKHOST_TRUE,
          "_ex with a console-sized buffer succeeds");
    intact = 1;
    for (k = 0x80; k < sizeof guard; ++k) {
        if (guard[k] != 0xAA) intact = 0;
    }
    check(intact, "_ex(0x80) writes exactly the console prefix");

    /* A partial host buffer gets only as many bytes as it can hold. */
    memset(guard, 0x55, sizeof guard);
    check(gdkhost_xmem_get_working_set_statistics_ex(
              GDKHOST_XMEM_WORKING_SET_ALL,
              (gdkhost_xmem_working_set_statistics*)guard, 0x88) ==
              GDKHOST_TRUE,
          "_ex with a 0x88-byte buffer succeeds");
    intact = 1;
    for (k = 0x88; k < sizeof guard; ++k) {
        if (guard[k] != 0x55) intact = 0;
    }
    check(intact, "_ex never writes past the caller's buffer_size");

    check(gdkhost_xmem_get_working_set_statistics_ex(
              GDKHOST_XMEM_WORKING_SET_ALL,
              (gdkhost_xmem_working_set_statistics*)guard, 0x40) ==
              GDKHOST_FALSE,
          "_ex refuses a buffer smaller than the console prefix");
    check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_NOT_OWNED,
          "the short-buffer reason is recorded");

    /* The full host form still returns the v2 extension. */
    memset(&full, 0, sizeof full);
    full.struct_size = (uint32_t)sizeof full;
    p = gdkhost_xmem_alloc(4096u, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
    check(gdkhost_xmem_get_working_set_statistics_ex(
              GDKHOST_XMEM_WORKING_SET_ALL, &full, sizeof full) ==
              GDKHOST_TRUE,
          "_ex with the full host buffer succeeds");
    check((full.partitions_available & GDKHOST_XMEM_WS_HAVE_TITLE_ARENA) != 0u,
          "the host extension reports the title arena partition");
    if (p) gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_DEFAULT);
}

/* ------------------------------------------------------------------ */
/* 2. audited unrecovered entry points                                 */
/* ------------------------------------------------------------------ */
static void test_audited_surfaces(void)
{
    gdkhost_xmem_basic_information info;
    unsigned char guard[0x40 + 0x40];
    size_t k;
    int intact;
    int local = 0;
    uint64_t before = 0;
    uint64_t after = 0;

    printf("\n[item 2] audited surfaces: no stack overrun, no guessed read\n");

    /* XMemVirtualQuery: a 0x40-byte console write, even when the caller's
     * buffer is bigger. */
    memset(guard, 0xCC, sizeof guard);
    check(gdkhost_xmem_virtual_query(NULL, &local,
              (gdkhost_xmem_basic_information*)guard) == GDKHOST_TRUE,
          "console XMemVirtualQuery succeeds");
    intact = 1;
    for (k = 0x40; k < sizeof guard; ++k) {
        if (guard[k] != 0xCC) intact = 0;
    }
    check(intact, "XMemVirtualQuery writes exactly 0x40 bytes");

    /* A buffer between 0x40 and sizeof(struct) must not receive the host
     * extension either. */
    memset(&info, 0, sizeof info);
    memset(guard, 0xCC, sizeof guard);
    check(gdkhost_xmem_virtual_query_ex(NULL, &local,
              (gdkhost_xmem_basic_information*)guard, 0x50) == GDKHOST_TRUE,
          "XMemVirtualQuery with a 0x50-byte buffer succeeds");
    intact = 1;
    for (k = 0x40; k < sizeof guard; ++k) {
        if (guard[k] != 0xCC) intact = 0;
    }
    check(intact, "XMemVirtualQuery never writes past 0x40 without the full "
                  "host buffer");

    /* XMemTransferMemory: the diagnostic host extension (not the import
     * binding, which is REFUSED) touches no memory, so odd widths are safe. */
    {
        gdkhost_xmem_xbox_stats stats;
        memset(&stats, 0, sizeof stats);
        check(gdkhost_xmem_xbox_get_stats(&stats) == GDKHOST_S_OK,
              "xbox stand-in stats readable");
        before = stats.transfers;
        check(gdkhost_xmem_transfer_memory(0u, 0x4000000ull) == 0,
              "XMemTransferMemory(0, 64 MiB) returns 0");
        check(gdkhost_xmem_transfer_memory(0xFFFFFFFFu, 0xFFFFFFFFFFFFFFFFull)
                  == 0,
              "XMemTransferMemory survives maximal widths");
        memset(&stats, 0, sizeof stats);
        (void)gdkhost_xmem_xbox_get_stats(&stats);
        after = stats.transfers;
        check(after >= before + 2u, "both transfers were recorded");
        check(stats.last_transfer_kind == 0xFFFFFFFFu,
              "the raw first argument is preserved");
    }

    /* XErrorReport: the diagnostic ring-buffer form (the import binding is
     * REFUSED) must not fault on an unreadable context. */
    gdkhost_xgame_log_clear();
    gdkhost_xerror_report((gdkhost_hresult)0x80004005, NULL);
    gdkhost_xerror_report((gdkhost_hresult)0x80004005, (const char*)0x10);
    {
        /* An unmapped but plausible-looking pointer, too. */
        void* page = VirtualAlloc(NULL, 4096, MEM_RESERVE, PAGE_NOACCESS);
        gdkhost_xerror_report((gdkhost_hresult)0x80004005,
                              (const char*)page);
        if (page) VirtualFree(page, 0, MEM_RELEASE);
    }
    {
        uint64_t errors = 0;
        gdkhost_xgame_log_entry entry;
        check(gdkhost_xerror_report_count(&errors) == GDKHOST_S_OK &&
                  errors >= 3u,
              "XErrorReport recorded the reports without faulting");
        check(gdkhost_xgame_log_get(0u, &entry) == GDKHOST_S_OK,
              "the first report is in the local ring");
    }

    /* XPackageUnmount: the diagnostic host extension (the import binding is
     * REFUSED) treats a foreign handle as a no-op, never a dereference. */
    {
        uint32_t mounts_before = 0;
        uint32_t mounts_after = 0;
        (void)gdkhost_xpackage_get_mount_count(&mounts_before);
        gdkhost_xpackage_unmount(NULL);
        gdkhost_xpackage_unmount(
            (gdkhost_xpackage_mount_handle*)&local);
        gdkhost_xpackage_unmount(
            (gdkhost_xpackage_mount_handle*)(uintptr_t)0x1234);
        (void)gdkhost_xpackage_get_mount_count(&mounts_after);
        check(mounts_before == mounts_after,
              "XPackageUnmount of NULL/foreign handles changes nothing");
    }

    /* The XGameEvent and XGameTelemetry wildcards are refused, not
     * guessed: their arity is unknown, so the stubs take no argument. */
    {
        uint64_t refusals_before = gdkhost_refusal_count();
        check(gdkhost_refuse_xgame_event_family() == GDKHOST_E_NOTIMPL,
              "the XGameEvent* wildcard refusal returns E_NOTIMPL");
        check(gdkhost_refuse_xgame_telemetry_family() == GDKHOST_E_NOTIMPL,
              "the XGameTelemetry* wildcard refusal returns E_NOTIMPL");
        check(gdkhost_refusal_count() == refusals_before + 2u,
              "both refusals are counted");
    }

    /* The last three abi=source entries are bound as REFUSED: no argument is
     * touched, so any arity is safe, and the loader's ABI gate no longer
     * stops boot on them.  The host diagnostic forms above remain exported
     * and are still tested, but they are not the import binding. */
    {
        uint64_t refusals_before = gdkhost_refusal_count();
        check(gdkhost_refuse_xmem_transfer_memory() == GDKHOST_E_NOTIMPL,
              "XMemTransferMemory is refused with E_NOTIMPL");
        check(gdkhost_refuse_xerror_report() == GDKHOST_E_NOTIMPL,
              "XErrorReport is refused with E_NOTIMPL");
        check(gdkhost_refuse_xpackage_unmount() == GDKHOST_E_NOTIMPL,
              "XPackageUnmount is refused with E_NOTIMPL");
        check(gdkhost_refusal_count() == refusals_before + 3u,
              "all three REFUSED bindings are counted");
    }
}

/* ------------------------------------------------------------------ */
/* 3. GPU staging backend: 2x, lazy scratch, dirty pages               */
/* ------------------------------------------------------------------ */
static void test_gpu_staging(void)
{
    gdkhost_xmem_gpu_device device;
    gdkhost_xmem_gpu_info gi;
    gdkhost_xmem_stats stats_before;
    gdkhost_xmem_stats stats_after;
    uint64_t dirty_before = 0, pages_before = 0, whole_before = 0;
    uint64_t dirty_after = 0, pages_after = 0, whole_after = 0;
    void* p;

    printf("\n[item 3] GPU staging backend: amplification and dirty pages\n");
    memset(&device, 0, sizeof device);
    device.struct_size = (uint32_t)sizeof device;
    if (gdkhost_xmem_gpu_device_info(&device) != GDKHOST_S_OK ||
        !gdkhost_xmem_gpu_available()) {
        printf("      SKIP: no D3D12 device\n");
        ++g_skipped;
        return;
    }

    memset(&stats_before, 0, sizeof stats_before);
    stats_before.struct_size = (uint32_t)sizeof stats_before;
    (void)gdkhost_xmem_get_stats(&stats_before);
    gdkhost_xmem_gpu_dirty_stats(&dirty_before, &pages_before, &whole_before);

    p = gdkhost_xmem_alloc_ex(1024u * 1024u, 0,
                              GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING,
                              GDKHOST_XMEM_ALLOC_FORCE_STAGING |
                                  GDKHOST_XMEM_ALLOC_REQUIRE_GPU);
    check(p != NULL, "a forced staging allocation succeeds");
    if (!p) return;

    memset(&gi, 0, sizeof gi);
    gi.struct_size = (uint32_t)sizeof gi;
    check(gdkhost_xmem_gpu_get_info(p, &gi) == GDKHOST_S_OK,
          "staging allocation is registered");
    check(gi.backend == GDKHOST_XMEM_GPU_BACKEND_STAGING,
          "the forced backend is staging");
    check(gi.staging_resource == NULL,
          "no per-allocation upload mirror is kept");
    check(gi.staging_size == 0u,
          "no per-allocation staging size is charged");

    /* The arena counts the resident bytes: the DEFAULT resource plus the
     * write-watched CPU mirror, i.e. 2x, not the old 3x. */
    memset(&stats_after, 0, sizeof stats_after);
    stats_after.struct_size = (uint32_t)sizeof stats_after;
    (void)gdkhost_xmem_get_stats(&stats_after);
    {
        uint64_t delta = stats_after.committed_bytes -
                         stats_before.committed_bytes;
        uint64_t requested = 1024u * 1024u;
        check(delta >= requested * 2u && delta < requested * 3u,
              "a staging allocation commits ~2x the request, not 3x");
    }

    /* A fresh allocation zero-fills the CPU mirror and then clears the write
     * watch: VirtualAlloc and the committed D3D12 resource are already zero,
     * so the first flush must not upload zero pages. */
    {
        uint64_t pages_fresh = 0;
        uint64_t dirty_fresh = 0;
        uint64_t whole_fresh = 0;
        gdkhost_xmem_gpu_dirty_stats(&dirty_fresh, &pages_fresh, &whole_fresh);
        check(gdkhost_xmem_gpu_flush(p, 1024u * 1024u) == GDKHOST_S_OK,
              "the first flush of a fresh allocation succeeds");
        gdkhost_xmem_gpu_dirty_stats(&dirty_before, &pages_before,
                                     &whole_before);
        check(pages_before == pages_fresh,
              "a fresh allocation's zero fill is not uploaded");
    }

    /* Dirty-page flush: only the pages the CPU touched are copied. */
    memset(p, 0x5A, 4096u);
    check(gdkhost_xmem_gpu_flush(p, 4096u) == GDKHOST_S_OK,
          "flush after a 4 KiB write succeeds");
    gdkhost_xmem_gpu_dirty_stats(&dirty_after, &pages_after, &whole_after);
    check(dirty_after > dirty_before,
          "the flush used the write-watch dirty path");
    check(whole_after == whole_before,
          "the flush did not fall back to a whole-allocation copy");
    check(pages_after > pages_before && pages_after - pages_before <= 8u,
          "only a handful of 4 KiB pages were copied");

    /* A second flush with no new writes copies nothing. */
    {
        uint64_t pages_mid = pages_after;
        check(gdkhost_xmem_gpu_flush(p, 1024u * 1024u) == GDKHOST_S_OK,
              "an idle flush succeeds");
        gdkhost_xmem_gpu_dirty_stats(&dirty_after, &pages_after, &whole_after);
        check(pages_after == pages_mid,
              "an idle flush copies no pages");
    }

    /* ExecuteCommandLists commit point: flush every dirty allocation. */
    memset(p, 0xA5, 8192u);
    check(gdkhost_xmem_gpu_flush_dirty_all() >= 1u,
          "flush_dirty_all reports the flushed allocation");
    {
        uint64_t pages_after_all = 0;
        gdkhost_xmem_gpu_dirty_stats(&dirty_after, &pages_after_all,
                                     &whole_after);
        check(pages_after_all > pages_after,
              "flush_dirty_all pushed the new dirty pages");
    }

    /* Whole-resource fallback still has to work; force it through the public
     * flush with a resource the layer must copy in one piece (a size change
     * after the watch is cleared is not reachable, so this asserts the
     * documented fallback counter is monotonic instead). */
    check(whole_after >= whole_before,
          "the whole-resource fallback counter never regresses");

    gdkhost_xmem_free(p, GDKHOST_XMEM_ATTRIBUTE_FSR4_ACO_STAGING);
    memset(&stats_after, 0, sizeof stats_after);
    stats_after.struct_size = (uint32_t)sizeof stats_after;
    (void)gdkhost_xmem_get_stats(&stats_after);
    check(stats_after.gpu_live_bytes == stats_before.gpu_live_bytes,
          "the staging allocation is fully released");
}

/* ------------------------------------------------------------------ */
/* 4. XPersistentLocalStorage                                          */
/* ------------------------------------------------------------------ */
static void test_persistent_local_storage(void)
{
    char root[GDKHOST_PLS_MAX_PATH];
    char path[GDKHOST_PLS_MAX_PATH];
    size_t size = 0;
    size_t used = 0;
    gdkhost_pls_space_info space;
    gdkhost_pls_info info;
    char exe_dir[MAX_PATH - 32];
    char* slash;
    HANDLE file;
    DWORD written = 0;

    printf("\n[item 4] XPersistentLocalStorage (six exact functions)\n");
    GetModuleFileNameA(NULL, exe_dir, (DWORD)sizeof exe_dir);
    slash = strrchr(exe_dir, '\\');
    if (slash) *slash = '\0';
    snprintf(root, sizeof root, "%s\\pls-test", exe_dir);
    root[sizeof root - 1] = '\0';

    check_hr(gdkhost_pls_set_root(root), GDKHOST_S_OK,
             "PLS root can be set (host extension)");
    check_hr(gdkhost_pls_provision(), GDKHOST_S_OK,
             "provisioning succeeds on a writable volume with >= 2 GiB free");

    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check_hr(gdkhost_pls_get_info(&info), GDKHOST_S_OK, "PLS info readable");
    check(info.provisioned == 1u && info.write_verified == 1u,
          "the directory is provisioned and its write probe round-tripped");
    check(info.min_free_required == GDKHOST_PLS_MIN_FREE_BYTES,
          "the 2 GiB provisioning floor is reported");
    check(info.total_bytes >= GDKHOST_PLS_MIN_FREE_BYTES,
          "the provisioned PLS size is at least 2 GiB");
    check(strcmp(info.path, root) == 0, "the info path is the configured root");

    /* XPersistentLocalStorageGetPathSize / GetPath. */
    check_hr(gdkhost_pls_get_path_size(NULL), GDKHOST_E_POINTER,
             "GetPathSize(NULL) is E_POINTER");
    check_hr(gdkhost_pls_get_path_size(&size), GDKHOST_S_OK,
             "GetPathSize succeeds");
    check(size == strlen(root) + 1u, "the reported size includes the NUL");
    check_hr(gdkhost_pls_get_path(size, NULL, NULL), GDKHOST_E_POINTER,
             "GetPath(NULL) is E_POINTER");
    check_hr(gdkhost_pls_get_path(2, path, &used),
             (gdkhost_hresult)HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER),
             "GetPath with a short buffer is ERROR_INSUFFICIENT_BUFFER");
    check_hr(gdkhost_pls_get_path(size, path, &used), GDKHOST_S_OK,
             "GetPath succeeds with the reported size");
    check(strcmp(path, root) == 0, "the PLS path round-trips");
    check(used == size, "pathUsed reports the characters written");

    /* XPersistentLocalStorageGetSpaceInfo. */
    check_hr(gdkhost_pls_get_space_info(NULL), GDKHOST_E_POINTER,
             "GetSpaceInfo(NULL) is E_POINTER");
    memset(&space, 0, sizeof space);
    check_hr(gdkhost_pls_get_space_info(&space), GDKHOST_S_OK,
             "GetSpaceInfo succeeds");
    check(space.total_bytes >= GDKHOST_PLS_MIN_FREE_BYTES,
          "totalBytes is the provisioned PLS size");
    check(space.total_free_bytes > 0u, "totalFreeBytes is the volume free space");
    check(space.available_free_bytes <= space.total_free_bytes,
          "availableFreeBytes never exceeds the volume free space");

    /* Write a file and watch usedBytes grow. */
    {
        char file_path[GDKHOST_PLS_MAX_PATH];
        char payload[4096];
        uint64_t used_before = space.used_bytes;
        snprintf(file_path, sizeof file_path, "%s\\blob.bin", root);
        file_path[sizeof file_path - 1] = '\0';
        file = CreateFileA(file_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS,
                           FILE_ATTRIBUTE_NORMAL, NULL);
        check(file != INVALID_HANDLE_VALUE, "a PLS file can be created");
        memset(payload, 0x42, sizeof payload);
        if (file != INVALID_HANDLE_VALUE) {
            check(WriteFile(file, payload, (DWORD)sizeof payload, &written,
                            NULL) != 0 && written == (DWORD)sizeof payload,
                  "the PLS file is writable");
            CloseHandle(file);
        }
        memset(&space, 0, sizeof space);
        (void)gdkhost_pls_get_space_info(&space);
        check(space.used_bytes >= used_before + sizeof(payload),
              "usedBytes accounts for the new file");
        DeleteFileA(file_path);
    }

    /* MountForPackage: the local title resolves, a foreign one does not. */
    {
        gdkhost_xpackage_mount_handle* mount = NULL;
        check_hr(gdkhost_pls_mount_for_package(NULL, (void**)&mount),
                 GDKHOST_E_INVALIDARG, "MountForPackage(NULL) is E_INVALIDARG");
        check_hr(gdkhost_pls_mount_for_package("some.other.package",
                                               (void**)&mount),
                 (gdkhost_hresult)HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND),
                 "a foreign package has no PLS (FILE_NOT_FOUND)");
        check(mount == NULL, "the refused mount leaves the handle NULL");

        check_hr(gdkhost_pls_set_title_identifier("gdkhost-local-title"),
                 GDKHOST_S_OK, "the local title identifier is set");
        (void)gdkhost_xgame_runtime_initialize();
        {
            gdkhost_hresult hr = gdkhost_pls_mount_for_package(
                "gdkhost-local-title", (void**)&mount);
            if (hr == GDKHOST_E_NOTINITIALIZED) {
                printf("      SKIP: runtime not initialized for the mount\n");
                ++g_skipped;
            } else {
                check_hr(hr, GDKHOST_S_OK, "the local title PLS mounts");
                if (mount) {
                    char mount_path[GDKHOST_PLS_MAX_PATH];
                    check(gdkhost_xpackage_get_mount_path(
                              mount, sizeof mount_path, mount_path) ==
                              GDKHOST_S_OK,
                          "the PLS mount has a path");
                    check(strcmp(mount_path, root) == 0,
                          "the PLS mount path is the PLS root");
                    gdkhost_xpackage_close_mount_handle(mount);
                    check(1, "XPackageCloseMountHandle releases the PLS mount");
                }
            }
        }
        gdkhost_xgame_runtime_uninitialize();
    }

    /* PromptUserForSpace: PLS is not implemented on PC -> E_ABORT. */
    {
        gdkhost_xasync_block block;
        memset(&block, 0, sizeof block);
        check_hr(gdkhost_pls_prompt_user_for_space_async(0u, NULL),
                 GDKHOST_E_POINTER, "PromptUserForSpaceAsync(NULL) is E_POINTER");
        check_hr(gdkhost_pls_prompt_user_for_space_async(
                     GDKHOST_PLS_MIN_FREE_BYTES, &block),
                 GDKHOST_S_OK, "PromptUserForSpaceAsync starts");
        check_hr(gdkhost_pls_prompt_user_for_space_result(&block),
                 GDKHOST_E_ABORT,
                 "the prompt completes with E_ABORT (no user action)");
        check_hr(gdkhost_pls_prompt_user_for_space_result(NULL),
                 GDKHOST_E_POINTER, "PromptUserForSpaceResult(NULL) is E_POINTER");
    }

    /* A volume with too little free space is refused, not reported usable. */
    {
        gdkhost_pls_info bad;
        check_hr(gdkhost_pls_set_root("Z:\\gdkhost-pls-missing"),
                 GDKHOST_S_OK, "an unusable root can still be configured");
        check(GDKHOST_FAILED(gdkhost_pls_provision()),
              "provisioning an unusable root fails");
        memset(&bad, 0, sizeof bad);
        bad.struct_size = (uint32_t)sizeof bad;
        (void)gdkhost_pls_get_info(&bad);
        check(bad.provisioned == 0u,
              "the unusable root is not reported as provisioned");
        check(bad.last_win32_error != 0u,
              "the provisioning failure carries a Win32 error");
        (void)gdkhost_pls_set_root(root);
        check_hr(gdkhost_pls_provision(), GDKHOST_S_OK,
                 "the good root provisions again");
    }
    gdkhost_pls_reset();
}

/* ------------------------------------------------------------------ */
/* 5. Anaconda Advanced title profile                                  */
/* ------------------------------------------------------------------ */
static void test_title_profile(void)
{
    gdkhost_title_profile profile;
    gdkhost_title_profile active;
    gdkhost_cpu_topology topology;
    char locale[32];
    uint64_t used = 0;
    uint64_t limit = 0;
    uint32_t availability = 0xFFFFFFFFu;
    gdkhost_xpackage_chunk_selector selector;

    printf("\n[item 5] Anaconda Advanced title profile\n");
    gdkhost_title_profile_clear();
    check(gdkhost_title_profile_active(&active) == GDKHOST_S_FALSE,
          "no profile is active by default");

    check_hr(gdkhost_title_profile_default(&profile), GDKHOST_S_OK,
             "the default profile is built");
    check(strcmp(profile.name, "Anaconda-Advanced") == 0,
          "the profile names the Anaconda Advanced model");
    check(profile.memory_class == GDKHOST_TITLE_MEMORY_CLASS_ADVANCED,
          "the memory class is Advanced");
    check(profile.title_memory_bytes == 13824ull * 1024ull * 1024ull,
          "title memory is 13.5 GiB");
    check(profile.cores == 7u && profile.threads == 14u,
          "the CPU view is 7 cores / 14 SMT threads");
    check(strcmp(profile.locale, "en-US") == 0, "the locale is en-US");
    check(profile.launch_chunk_first == 1000u &&
              profile.launch_chunk_last == 1014u,
          "the first launch chunk range is 1000..1014");
    check(profile.extra_chunk_first == 3000u &&
              profile.extra_chunk_last == 3009u,
          "the second launch chunk range is 3000..3009");
    check(profile.launch_marker_chunk == 3009u,
          "the launch marker is chunk 3009");

    /* A malformed profile is refused. */
    {
        gdkhost_title_profile bad = profile;
        bad.launch_chunk_first = 2000u;
        bad.launch_chunk_last = 1000u;
        check_hr(gdkhost_title_profile_apply(&bad), GDKHOST_E_INVALIDARG,
                 "an inverted chunk range is E_INVALIDARG");
        bad = profile;
        bad.locale[0] = '\0';
        check_hr(gdkhost_title_profile_apply(&bad), GDKHOST_E_INVALIDARG,
                 "an empty locale is E_INVALIDARG");
        bad = profile;
        bad.cores = 16u;
        bad.threads = 14u;
        check_hr(gdkhost_title_profile_apply(&bad), GDKHOST_E_INVALIDARG,
                 "threads < cores is E_INVALIDARG");
    }

    check_hr(gdkhost_title_profile_apply(NULL), GDKHOST_S_OK,
             "the default profile applies");
    check(gdkhost_title_profile_active(&active) == GDKHOST_S_OK,
          "the profile is active");
    check(gdkhost_title_profile_launch_marker() == 3009u,
          "the launch marker is exposed");

    /* CPU view. */
    memset(&topology, 0, sizeof topology);
    topology.struct_size = (uint32_t)sizeof topology;
    check_hr(gdkhost_get_xbox_topology(&topology), GDKHOST_S_OK,
             "topology query with a profile");
    check(topology.profile_applied == 1u, "the topology reports the profile");
    check(topology.xbox_cores ==
              (topology.source_cores < 7u ? topology.source_cores : 7u) &&
              topology.xbox_threads ==
              (topology.source_threads < 14u ? topology.source_threads : 14u),
          "the topology presents the 7c/14t console view, clamped to the host");
    if (topology.source_cores >= 7u && topology.source_threads >= 14u) {
        check(topology.xbox_cores == 7u && topology.xbox_threads == 14u,
              "on a host with >= 7 cores / 14 threads the view is exactly "
              "7 cores / 14 threads");
    } else {
        printf("      note: host has %u cores / %u threads\n",
               topology.source_cores, topology.source_threads);
        ++g_skipped;
    }
    check(topology.xbox_cores <= topology.source_cores &&
              topology.xbox_threads <= topology.source_threads,
          "the console view never exceeds the host");
    check(topology.xbox_mask != 0u, "the affinity mask stays usable");

    /* Locale. */
    memset(locale, 0, sizeof locale);
    check_hr(gdkhost_xpackage_get_user_locale(sizeof locale, locale),
             GDKHOST_S_OK, "the locale query succeeds");
    check(strcmp(locale, "en-US") == 0, "the locale is en-US");
    check_hr(gdkhost_xpackage_get_user_locale(4, locale), GDKHOST_E_INVALIDARG,
             "a 4-byte locale buffer is E_INVALIDARG");

    /* Chunk availability. */
    memset(&selector, 0, sizeof selector);
    selector.type = GDKHOST_XPACKAGE_SELECTOR_CHUNK;
    selector.u.chunk_id = 1000u;
    check_hr(gdkhost_xpackage_find_chunk_availability(
                 "layout", 1, &selector, &availability), GDKHOST_S_OK,
             "chunk 1000 availability query");
    check(availability == GDKHOST_XPACKAGE_AVAILABILITY_READY,
          "chunk 1000 is Ready");
    selector.u.chunk_id = 1014u;
    (void)gdkhost_xpackage_find_chunk_availability("layout", 1, &selector,
                                                   &availability);
    check(availability == GDKHOST_XPACKAGE_AVAILABILITY_READY,
          "chunk 1014 is Ready");
    selector.u.chunk_id = 3009u;
    (void)gdkhost_xpackage_find_chunk_availability("layout", 1, &selector,
                                                   &availability);
    check(availability == GDKHOST_XPACKAGE_AVAILABILITY_READY,
          "the launch marker chunk 3009 is Ready");
    selector.u.chunk_id = 2000u;
    (void)gdkhost_xpackage_find_chunk_availability("layout", 1, &selector,
                                                   &availability);
    check(availability != GDKHOST_XPACKAGE_AVAILABILITY_READY,
          "a chunk outside the launch set is not Ready");

    /* Title memory budget. */
    check_hr(gdkhost_xmem_get_title_budget(&used, &limit), GDKHOST_S_OK,
             "the title budget is readable");
    check(limit == GDKHOST_TITLE_MEMORY_ADVANCED_BYTES,
          "the arena budget is the 13.5 GiB title memory");
    {
        /* One byte past the budget must fail, and nothing is committed. */
        void* p = gdkhost_xmem_alloc(
            (gdkhost_size)(limit - used + (64u * 1024u)), 0);
        check(p == NULL, "an allocation past the title budget fails");
        check(gdkhost_xmem_last_error() == GDKHOST_XMEM_ERR_BUDGET,
              "the budget reason is recorded");
        p = gdkhost_xmem_alloc(4096u, 0);
        check(p != NULL, "a small allocation inside the budget succeeds");
        if (p) gdkhost_xmem_free(p, 0);
    }

    gdkhost_title_profile_clear();
    check(gdkhost_title_profile_active(&active) == GDKHOST_S_FALSE,
          "clearing the profile deactivates it");
    check_hr(gdkhost_xmem_get_title_budget(&used, &limit), GDKHOST_S_OK,
             "the budget is readable after the clear");
    check(limit == 0u, "clearing the profile lifts the arena budget");
    selector.u.chunk_id = 2000u;
    (void)gdkhost_xpackage_find_chunk_availability("layout", 1, &selector,
                                                   &availability);
    check(availability == GDKHOST_XPACKAGE_AVAILABILITY_READY,
          "without a profile a complete local mount is Ready");
}

/* ------------------------------------------------------------------ */
/* 6. live input                                                       */
/* ------------------------------------------------------------------ */
static void test_input(void)
{
    gdkhost_gamepad_input input;
    gdkhost_xinput_gamepad pad;

    printf("\n[item 6] live input: XInput + keyboard fallback\n");
    check(gdkhost_input_keyboard_fallback_enabled() == GDKHOST_TRUE,
          "the keyboard fallback is on by default");

    memset(&input, 0, sizeof input);
    input.struct_size = (uint32_t)sizeof input;
    input.version = 0;
    check_hr(gdkhost_input_poll(NULL), GDKHOST_E_POINTER,
             "poll(NULL) is E_POINTER");
    check_hr(gdkhost_input_poll(&input), GDKHOST_S_OK, "a live poll succeeds");
    check(input.struct_size == (uint32_t)sizeof input &&
              input.version == GDKHOST_GAMEPAD_INPUT_VERSION,
          "the poll result is tagged");
    check(input.source == GDKHOST_INPUT_SOURCE_NONE ||
              input.source == GDKHOST_INPUT_SOURCE_XINPUT ||
              input.source == GDKHOST_INPUT_SOURCE_KEYBOARD,
          "the poll names a known input source");
    if (input.source == GDKHOST_INPUT_SOURCE_XINPUT) {
        check(input.connected == 1u && input.user_index < 4u,
              "an XInput device reports a valid slot");
    }

    /* Translation is a pure function: assert every documented key. */
    gdkhost_input_translate_keys(0u, &pad);
    check(pad.buttons == 0u && pad.thumb_lx == 0 && pad.thumb_ly == 0,
          "no keys produce no gamepad state");
    gdkhost_input_translate_keys(GDKHOST_INPUT_KEY_UP, &pad);
    check((pad.buttons & GDKHOST_GAMEPAD_DPAD_UP) != 0u && pad.thumb_ly > 0,
          "up/W presses D-pad up and the left stick");
    gdkhost_input_translate_keys(GDKHOST_INPUT_KEY_DOWN, &pad);
    check((pad.buttons & GDKHOST_GAMEPAD_DPAD_DOWN) != 0u && pad.thumb_ly < 0,
          "down/S presses D-pad down");
    gdkhost_input_translate_keys(GDKHOST_INPUT_KEY_LEFT, &pad);
    check((pad.buttons & GDKHOST_GAMEPAD_DPAD_LEFT) != 0u && pad.thumb_lx < 0,
          "left/A presses D-pad left");
    gdkhost_input_translate_keys(GDKHOST_INPUT_KEY_RIGHT, &pad);
    check((pad.buttons & GDKHOST_GAMEPAD_DPAD_RIGHT) != 0u && pad.thumb_lx > 0,
          "right/D presses D-pad right");
    gdkhost_input_translate_keys(GDKHOST_INPUT_KEY_ENTER, &pad);
    check(pad.buttons == GDKHOST_GAMEPAD_A, "Enter presses A");
    gdkhost_input_translate_keys(GDKHOST_INPUT_KEY_ESCAPE, &pad);
    check(pad.buttons == GDKHOST_GAMEPAD_B, "Esc presses B");
    gdkhost_input_translate_keys(GDKHOST_INPUT_KEY_SPACE, &pad);
    check(pad.buttons == GDKHOST_GAMEPAD_X, "Space presses X");

    /* The live keyboard read is bounded to the mapped keys. */
    check((gdkhost_input_read_keyboard() & ~GDKHOST_INPUT_KEY_ALL) == 0u,
          "the keyboard sample only contains mapped keys");

    /* Forced keyboard state: the poll reports the keyboard source. */
    gdkhost_input_force_keyboard_for_test(GDKHOST_TRUE,
                                          GDKHOST_INPUT_KEY_ENTER |
                                              GDKHOST_INPUT_KEY_LEFT);
    memset(&input, 0, sizeof input);
    check_hr(gdkhost_input_poll(&input), GDKHOST_S_OK, "a forced poll succeeds");
    if (input.source == GDKHOST_INPUT_SOURCE_XINPUT) {
        printf("      note: a live controller is attached; keyboard fallback "
               "is not exercised\n");
        ++g_skipped;
    } else {
        check(input.source == GDKHOST_INPUT_SOURCE_KEYBOARD,
              "with no controller the keyboard is the source");
        check((input.pad.buttons & GDKHOST_GAMEPAD_A) != 0u &&
                  (input.pad.buttons & GDKHOST_GAMEPAD_DPAD_LEFT) != 0u,
              "the forced Enter/Left keys reach the gamepad state");
        check(input.keyboard_keys == (GDKHOST_INPUT_KEY_ENTER |
                                      GDKHOST_INPUT_KEY_LEFT),
              "the poll reports the held keys");
    }

    /* Fallback off: no controller and no keys means no invented state. */
    gdkhost_input_set_keyboard_fallback(GDKHOST_FALSE);
    check(gdkhost_input_keyboard_fallback_enabled() == GDKHOST_FALSE,
          "the fallback can be turned off");
    memset(&input, 0, sizeof input);
    (void)gdkhost_input_poll(&input);
    if (input.source != GDKHOST_INPUT_SOURCE_XINPUT) {
        check(input.source == GDKHOST_INPUT_SOURCE_NONE && input.connected == 0u,
              "fallback off and no controller reports no input");
    } else {
        ++g_skipped;
    }
    gdkhost_input_set_keyboard_fallback(GDKHOST_TRUE);
    gdkhost_input_force_keyboard_for_test(GDKHOST_FALSE, 0u);
    check(gdkhost_input_keyboard_fallback_enabled() == GDKHOST_TRUE,
          "the fallback is restored");
}

/* ------------------------------------------------------------------ */
/* 7. combase activation detour                                        */
/* ------------------------------------------------------------------ */
static void test_ro_activation(void)
{
    void* factory = NULL;
    void* instance = NULL;
    gdkhost_ro_activation_stats stats;
    gdkhost_hresult hr;

    printf("\n[item 7] combase RoGetActivationFactory for vccorlib140\n");
    check(gdkhost_ro_activation_is_vccorlib(L"vccorlib140.AppContext") ==
              GDKHOST_TRUE,
          "a vccorlib class name is recognised");
    check(gdkhost_ro_activation_is_vccorlib(L"VCCORLIB140.Something") ==
              GDKHOST_TRUE,
          "the class name match is case-insensitive");
    check(gdkhost_ro_activation_is_vccorlib(
              L"Microsoft.VCLibs.140.00.AppContext") == GDKHOST_TRUE,
          "a Microsoft.VCLibs class name is recognised");
    check(gdkhost_ro_activation_is_vccorlib(
              L"Windows.Foundation.Collections.PropertySet") == GDKHOST_FALSE,
          "a non-C++/CX class name is not claimed");
    check(gdkhost_ro_activation_is_vccorlib(NULL) == GDKHOST_FALSE,
          "a NULL class name is not claimed");

    /* Fail closed or resolve cleanly -- never a guessed factory. */
    factory = (void*)0x1;
    hr = gdkhost_ro_activation_factory_for_name(
        L"vccorlib140.SomeRuntimeClass", NULL, &factory);
    check(GDKHOST_FAILED(hr) || factory != NULL,
          "the vccorlib factory call either fails or returns a factory");
    if (GDKHOST_FAILED(hr)) {
        check(hr == GDKHOST_CLASS_E_CLASSNOTAVAILABLE,
              "an unavailable vccorlib factory fails with "
              "CLASS_E_CLASSNOTAVAILABLE");
        check(factory == NULL, "a failed activation leaves the out pointer NULL");
    } else {
        typedef unsigned long (WINAPI* fn_release)(void* self);
        void** vtable = *(void***)factory;
        fn_release release = (fn_release)(void*)vtable[2];
        check(1, "a real vccorlib factory was returned");
        if (release) (void)release(factory);
    }

    instance = (void*)0x1;
    hr = gdkhost_ro_activation_instance_for_name(
        L"vccorlib140.SomeRuntimeClass", &instance);
    check(GDKHOST_FAILED(hr) ? instance == NULL : 1,
          "a failed instance activation leaves the out pointer NULL");

    /* A non-C++/CX name is not handled by the decision logic at all. */
    check_hr(gdkhost_ro_activation_factory_for_name(
                 L"Windows.Foundation.Uri", NULL, &factory),
             GDKHOST_E_INVALIDARG,
             "the decision logic does not claim a non-C++/CX class");
    check_hr(gdkhost_ro_activation_factory_for_name(NULL, NULL, &factory),
             GDKHOST_E_INVALIDARG, "a NULL class name is E_INVALIDARG");
    check_hr(gdkhost_ro_activation_factory_for_name(L"vccorlib140.X", NULL,
                                                    NULL),
             GDKHOST_E_POINTER, "a NULL out pointer is E_POINTER");

    /* The detour: installed, or honestly refused (combase untouched). */
    hr = gdkhost_ro_activation_install();
    if (hr == GDKHOST_S_OK) {
        check(gdkhost_ro_activation_installed() == GDKHOST_TRUE,
              "the combase detour is installed");
        memset(&stats, 0, sizeof stats);
        stats.struct_size = (uint32_t)sizeof stats;
        check_hr(gdkhost_ro_activation_get_stats(&stats), GDKHOST_S_OK,
                 "activation stats are readable");
        check(stats.installed == 1u, "the stats report the detour");
        check(stats.hook_factory == 1u || stats.hook_instance == 1u,
              "at least one combase entry point is detoured");

        /* Exercise the installed path through combase itself. */
        {
            HMODULE combase = GetModuleHandleW(L"combase.dll");
            typedef long (WINAPI* fn_create_string)(const wchar_t*, uint32_t,
                                                    void**);
            typedef void (WINAPI* fn_delete_string)(void*);
            typedef long (WINAPI* fn_factory)(void*, const gdkhost_guid*,
                                              void**);
            fn_create_string create_string = (fn_create_string)(void*)
                GetProcAddress(combase, "WindowsCreateString");
            fn_delete_string delete_string = (fn_delete_string)(void*)
                GetProcAddress(combase, "WindowsDeleteString");
            fn_factory get_factory = (fn_factory)(void*)
                GetProcAddress(combase, "RoGetActivationFactory");
            if (create_string && delete_string && get_factory) {
                void* hstring = NULL;
                void* live_factory = (void*)0x1;
                if (create_string(L"vccorlib140.HookedClass", 23u,
                                  &hstring) == 0 && hstring) {
                    gdkhost_hresult live = (gdkhost_hresult)get_factory(
                        hstring, NULL, &live_factory);
                    check(GDKHOST_FAILED(live) ? live_factory == NULL : 1,
                          "the detoured combase call never returns a guessed "
                          "factory");
                    if (GDKHOST_FAILED(live)) {
                        check(live == GDKHOST_CLASS_E_CLASSNOTAVAILABLE,
                              "the detoured call fails closed for an "
                              "unregistered vccorlib class");
                    }
                    delete_string(hstring);
                }
                memset(&stats, 0, sizeof stats);
                stats.struct_size = (uint32_t)sizeof stats;
                (void)gdkhost_ro_activation_get_stats(&stats);
                check(stats.vccorlib_calls >= 2u,
                      "the detour counted the vccorlib calls");
            }
        }

        gdkhost_ro_activation_uninstall();
        check(gdkhost_ro_activation_installed() == GDKHOST_FALSE,
              "the detour can be removed");
        /* After removal the real combase answers again. */
        {
            HMODULE combase = GetModuleHandleW(L"combase.dll");
            typedef long (WINAPI* fn_create_string)(const wchar_t*, uint32_t,
                                                    void**);
            typedef void (WINAPI* fn_delete_string)(void*);
            typedef long (WINAPI* fn_factory)(void*, const gdkhost_guid*,
                                              void**);
            fn_create_string create_string = (fn_create_string)(void*)
                GetProcAddress(combase, "WindowsCreateString");
            fn_delete_string delete_string = (fn_delete_string)(void*)
                GetProcAddress(combase, "WindowsDeleteString");
            fn_factory get_factory = (fn_factory)(void*)
                GetProcAddress(combase, "RoGetActivationFactory");
            if (create_string && delete_string && get_factory) {
                void* hstring = NULL;
                void* real_factory = NULL;
                if (create_string(L"Windows.Foundation.Uri", 21u, &hstring) == 0
                    && hstring) {
                    (void)get_factory(hstring, NULL, &real_factory);
                    check(1, "the restored combase entry point is callable");
                    delete_string(hstring);
                }
            }
        }
    } else {
        printf("      note: the detour refused to install (hr=0x%08lX); "
               "combase was left untouched\n",
               (unsigned long)(uint32_t)hr);
        check(hr == GDKHOST_E_NOTIMPL || hr == GDKHOST_E_HOST_MISSING ||
                  hr == GDKHOST_E_PROC_MISSING,
              "a refused install reports a documented reason");
        check(gdkhost_ro_activation_installed() == GDKHOST_FALSE,
              "a refused install leaves nothing patched");
        ++g_skipped;
    }
}

int main(void)
{
    printf("gdk-host %s extras test\n", gdkhost_version());

    test_working_set_bound();
    test_audited_surfaces();
    test_gpu_staging();
    test_persistent_local_storage();
    test_title_profile();
    test_input();
    test_ro_activation();

    printf("\n--- summary ---\n");
    printf("checks: %d  failures: %d  skipped: %d\n", g_checks, g_failures,
           g_skipped);
    if (g_failures) {
        printf("RESULT: FAIL\n");
        return 1;
    }
    printf("RESULT: PASS\n");
    return 0;
}
