/* xpersistentlocalstorage.c -- Persistent Local Storage backed by a writable
 * local directory.  See gdkhost/xpersistentlocalstorage.h for the provenance
 * of the six public entry points and for what the host does not provide
 * (encryption, tamper resistance, guaranteed provisioning, shareable PLS).
 *
 * No package, XVC, catalog or encrypted container is read here: PLS is a plain
 * directory the title writes to.
 */
#include "internal.h"
#include "gdkhost/xpersistentlocalstorage.h"

#include <stdlib.h>
#include <wchar.h>

typedef struct pls_state {
    SRWLOCK lock;
    char root[GDKHOST_PLS_MAX_PATH];
    char title_identifier[GDKHOST_PLS_MAX_IDENTIFIER];
    uint64_t total_bytes;
    int provisioned;
    int write_verified;
    uint64_t used_bytes;
    uint64_t volume_free_bytes;
    uint64_t total_free_bytes;
    uint32_t last_win32_error;
    uint32_t probed;
} pls_state;

static pls_state g_pls = {
    SRWLOCK_INIT, "", "gdkhost-local-title", GDKHOST_PLS_DEFAULT_BYTES,
    0, 0, 0, 0, 0, 0, 0
};

/* ------------------------------------------------------------------ */
/* path helpers                                                       */
/* ------------------------------------------------------------------ */
static void copy_text(char* dst, size_t capacity, const char* src)
{
    size_t n;
    if (!dst || capacity == 0) return;
    if (!src) src = "";
    n = strlen(src);
    if (n >= capacity) n = capacity - 1u;
    memcpy(dst, src, n);
    dst[n] = '\0';
}

/* %LOCALAPPDATA%\gdkhost\pls, or the GDKHOST_PLS_ROOT override.  Returns 0
 * when no usable base exists. */
static int default_root(char* out, size_t capacity)
{
    const char* env = getenv("GDKHOST_PLS_ROOT");
    wchar_t base[260];
    wchar_t wide[GDKHOST_PLS_MAX_PATH];
    char utf8[GDKHOST_PLS_MAX_PATH];
    DWORD length;
    int converted;
    int written;

    if (env && env[0]) {
        if (strlen(env) >= capacity) return 0;
        copy_text(out, capacity, env);
        return 1;
    }
    length = GetEnvironmentVariableW(L"LOCALAPPDATA", base,
                                     (DWORD)(sizeof base / sizeof base[0]));
    if (length == 0u || length >= sizeof base / sizeof base[0]) return 0;
    written = _snwprintf(wide, sizeof wide / sizeof wide[0], L"%s%s%s", base,
                         (base[length - 1u] == L'\\' ||
                          base[length - 1u] == L'/') ? L"" : L"\\",
                         L"gdkhost\\pls");
    if (written <= 0) return 0;
    converted = WideCharToMultiByte(CP_UTF8, 0, wide, -1, utf8,
                                    (int)sizeof utf8, NULL, NULL);
    if (converted <= 0 || (size_t)converted > capacity) return 0;
    memcpy(out, utf8, (size_t)converted);
    return 1;
}

static int to_wide(const char* utf8, wchar_t* out, size_t count)
{
    int converted;
    if (!utf8 || !out || count == 0) return 0;
    converted = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, out, (int)count);
    return converted > 0;
}

/* Recursive sum of file sizes under a directory.  Bounded depth so a
 * pathological tree cannot recurse without limit. */
static uint64_t directory_bytes(const wchar_t* path, int depth)
{
    wchar_t pattern[GDKHOST_PLS_MAX_PATH];
    WIN32_FIND_DATAW data;
    HANDLE find;
    uint64_t total = 0;

    if (depth > 16) return 0;
    if (_snwprintf(pattern, sizeof pattern / sizeof pattern[0], L"%s\\*",
                   path) <= 0) {
        return 0;
    }
    find = FindFirstFileW(pattern, &data);
    if (find == INVALID_HANDLE_VALUE) return 0;
    do {
        if (wcscmp(data.cFileName, L".") == 0 ||
            wcscmp(data.cFileName, L"..") == 0) {
            continue;
        }
        if ((data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0u) {
            wchar_t child[GDKHOST_PLS_MAX_PATH];
            if (_snwprintf(child, sizeof child / sizeof child[0], L"%s\\%s",
                           path, data.cFileName) > 0) {
                total += directory_bytes(child, depth + 1);
            }
        } else {
            total += ((uint64_t)data.nFileSizeHigh << 32) |
                     (uint64_t)data.nFileSizeLow;
        }
    } while (FindNextFileW(find, &data));
    FindClose(find);
    return total;
}

/* Create the directory tree, then prove it is writable with a probe file. */
static int provision_root(const char* root, uint32_t* win32_error,
                          int* write_verified)
{
    wchar_t wide[GDKHOST_PLS_MAX_PATH];
    wchar_t probe[GDKHOST_PLS_MAX_PATH];
    DWORD attributes;
    HANDLE file;
    const char probe_text[] = "gdk-host persistent local storage probe";
    char readback[sizeof probe_text];
    DWORD read = 0;

    *win32_error = 0;
    *write_verified = 0;
    if (!to_wide(root, wide, GDKHOST_COUNTOF(wide))) {
        *win32_error = ERROR_INVALID_NAME;
        return 0;
    }

    attributes = GetFileAttributesW(wide);
    if (attributes == INVALID_FILE_ATTRIBUTES) {
        if (!CreateDirectoryW(wide, NULL)) {
            DWORD error = GetLastError();
            if (error != ERROR_ALREADY_EXISTS) {
                *win32_error = error;
                return 0;
            }
        }
        attributes = GetFileAttributesW(wide);
    }
    if (attributes == INVALID_FILE_ATTRIBUTES ||
        (attributes & FILE_ATTRIBUTE_DIRECTORY) == 0u) {
        *win32_error = GetLastError();
        if (*win32_error == 0) *win32_error = ERROR_DIRECTORY;
        return 0;
    }

    if (_snwprintf(probe, sizeof probe / sizeof probe[0], L"%s\\%s", wide,
                   L".gdkhost-pls-probe") <= 0) {
        *win32_error = ERROR_BUFFER_OVERFLOW;
        return 0;
    }
    file = CreateFileW(probe, GENERIC_WRITE | GENERIC_READ, 0, NULL,
                       CREATE_ALWAYS, FILE_ATTRIBUTE_TEMPORARY, NULL);
    if (file == INVALID_HANDLE_VALUE) {
        *win32_error = GetLastError();
        return 0;
    }
    {
        DWORD written = 0;
        BOOL ok = WriteFile(file, probe_text, (DWORD)sizeof probe_text,
                            &written, NULL);
        if (!ok || written != (DWORD)sizeof probe_text) {
            *win32_error = GetLastError();
            if (*win32_error == 0) *win32_error = ERROR_WRITE_FAULT;
        } else {
            SetFilePointer(file, 0, NULL, FILE_BEGIN);
            if (ReadFile(file, readback, (DWORD)sizeof readback, &read, NULL) &&
                read == (DWORD)sizeof probe_text &&
                memcmp(readback, probe_text, sizeof probe_text) == 0) {
                *write_verified = 1;
            } else {
                *win32_error = GetLastError();
                if (*win32_error == 0) *win32_error = ERROR_READ_FAULT;
            }
        }
    }
    CloseHandle(file);
    DeleteFileW(probe);
    return 1;
}

/* Caller holds g_pls.lock exclusively. */
static gdkhost_hresult provision_locked(void)
{
    uint64_t free_bytes = 0;

    wchar_t wide[GDKHOST_PLS_MAX_PATH];
    ULARGE_INTEGER free_available;

    if (g_pls.provisioned) return GDKHOST_S_OK;
    if (!g_pls.root[0] && !default_root(g_pls.root, sizeof g_pls.root)) {
        g_pls.last_win32_error = ERROR_PATH_NOT_FOUND;
        gdkhost_log(1, "XPersistentLocalStorage: no writable base directory "
                       "(LOCALAPPDATA/GDKHOST_PLS_ROOT unset)");
        return GDKHOST_E_HOST_MISSING;
    }
    if (!provision_root(g_pls.root, &g_pls.last_win32_error,
                        &g_pls.write_verified)) {
        gdkhost_log(1, "XPersistentLocalStorage: the PLS root is not usable");
        return (gdkhost_hresult)HRESULT_FROM_WIN32(g_pls.last_win32_error);
    }
    if (!g_pls.write_verified) {
        /* A directory that accepts no write is not PLS. */
        return (gdkhost_hresult)HRESULT_FROM_WIN32(g_pls.last_win32_error
                                                       ? g_pls.last_win32_error
                                                       : ERROR_WRITE_FAULT);
    }

    if (!to_wide(g_pls.root, wide, GDKHOST_COUNTOF(wide))) {
        g_pls.last_win32_error = ERROR_INVALID_NAME;
        return (gdkhost_hresult)HRESULT_FROM_WIN32(ERROR_INVALID_NAME);
    }
    free_available.QuadPart = 0;
    if (!GetDiskFreeSpaceExW(wide, &free_available, NULL, NULL)) {
        g_pls.last_win32_error = GetLastError();
        return (gdkhost_hresult)HRESULT_FROM_WIN32(g_pls.last_win32_error);
    }
    free_bytes = (uint64_t)free_available.QuadPart;

    g_pls.volume_free_bytes = free_bytes;
    g_pls.used_bytes = directory_bytes(wide, 0);
    g_pls.provisioned = 1;
    g_pls.probed = 1;

    if (free_bytes < GDKHOST_PLS_MIN_FREE_BYTES) {
        g_pls.last_win32_error = ERROR_DISK_FULL;
        gdkhost_log(1, "XPersistentLocalStorage: fewer than 2 GiB free on the "
                       "PLS volume; refusing to provision");
        return (gdkhost_hresult)HRESULT_FROM_WIN32(ERROR_DISK_FULL);
    }
    gdkhost_log(2, "XPersistentLocalStorage: local PLS provisioned");
    return GDKHOST_S_OK;
}

/* Caller holds g_pls.lock exclusively.  Refresh the used/free figures. */
static void refresh_space_locked(void)
{
    wchar_t wide[GDKHOST_PLS_MAX_PATH];
    ULARGE_INTEGER free_available;

    if (!to_wide(g_pls.root, wide, GDKHOST_COUNTOF(wide))) return;
    free_available.QuadPart = 0;
    if (GetDiskFreeSpaceExW(wide, &free_available, NULL, NULL)) {
        g_pls.volume_free_bytes = (uint64_t)free_available.QuadPart;
    }
    g_pls.used_bytes = directory_bytes(wide, 0);
    g_pls.total_free_bytes = g_pls.volume_free_bytes;
}

/* ------------------------------------------------------------------ */
/* configuration (host extension)                                     */
/* ------------------------------------------------------------------ */
gdkhost_hresult GDKHOST_CALL gdkhost_pls_set_root(const char* path)
{
    size_t length;

    if (!path || !path[0]) return GDKHOST_E_INVALIDARG;
    length = strlen(path);
    if (length >= sizeof g_pls.root) return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&g_pls.lock);
    memcpy(g_pls.root, path, length + 1u);
    g_pls.provisioned = 0;
    g_pls.write_verified = 0;
    g_pls.probed = 0;
    g_pls.used_bytes = 0;
    g_pls.volume_free_bytes = 0;
    g_pls.total_free_bytes = 0;
    g_pls.last_win32_error = 0;
    ReleaseSRWLockExclusive(&g_pls.lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_pls_set_title_identifier(
    const char* identifier)
{
    size_t length;

    if (!identifier || !identifier[0]) return GDKHOST_E_INVALIDARG;
    length = strlen(identifier);
    if (length >= sizeof g_pls.title_identifier) return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&g_pls.lock);
    memcpy(g_pls.title_identifier, identifier, length + 1u);
    ReleaseSRWLockExclusive(&g_pls.lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_pls_set_total_bytes(uint64_t total_bytes)
{
    if (total_bytes < GDKHOST_PLS_MIN_FREE_BYTES) return GDKHOST_E_INVALIDARG;
    AcquireSRWLockExclusive(&g_pls.lock);
    g_pls.total_bytes = total_bytes;
    ReleaseSRWLockExclusive(&g_pls.lock);
    return GDKHOST_S_OK;
}

void GDKHOST_CALL gdkhost_pls_reset(void)
{
    AcquireSRWLockExclusive(&g_pls.lock);
    g_pls.root[0] = '\0';
    copy_text(g_pls.title_identifier, sizeof g_pls.title_identifier,
              "gdkhost-local-title");
    g_pls.total_bytes = GDKHOST_PLS_DEFAULT_BYTES;
    g_pls.provisioned = 0;
    g_pls.write_verified = 0;
    g_pls.probed = 0;
    g_pls.used_bytes = 0;
    g_pls.volume_free_bytes = 0;
    g_pls.total_free_bytes = 0;
    g_pls.last_win32_error = 0;
    ReleaseSRWLockExclusive(&g_pls.lock);
}

gdkhost_hresult GDKHOST_CALL gdkhost_pls_provision(void)
{
    gdkhost_hresult hr;
    AcquireSRWLockExclusive(&g_pls.lock);
    hr = provision_locked();
    ReleaseSRWLockExclusive(&g_pls.lock);
    return hr;
}

gdkhost_hresult GDKHOST_CALL gdkhost_pls_get_info(gdkhost_pls_info* info)
{
    gdkhost_hresult hr;

    if (!info) return GDKHOST_E_POINTER;
    if (info->struct_size != 0 &&
        info->struct_size < (uint32_t)sizeof *info) {
        return GDKHOST_E_INVALIDARG;
    }
    if (info->version != 0 && info->version > GDKHOST_PLS_INFO_VERSION) {
        return GDKHOST_E_INVALIDARG;
    }

    AcquireSRWLockExclusive(&g_pls.lock);
    hr = provision_locked();
    memset(info, 0, sizeof *info);
    info->struct_size = (uint32_t)sizeof *info;
    info->version = GDKHOST_PLS_INFO_VERSION;
    copy_text(info->path, sizeof info->path, g_pls.root);
    copy_text(info->title_identifier, sizeof info->title_identifier,
              g_pls.title_identifier);
    info->provisioned = (uint32_t)(g_pls.provisioned ? 1 : 0);
    info->write_verified = (uint32_t)(g_pls.write_verified ? 1 : 0);
    info->total_bytes = g_pls.total_bytes;
    info->used_bytes = g_pls.used_bytes;
    info->total_free_bytes = g_pls.total_free_bytes;
    info->volume_free_bytes = g_pls.volume_free_bytes;
    info->min_free_required = GDKHOST_PLS_MIN_FREE_BYTES;
    info->last_win32_error = g_pls.last_win32_error;
    if (g_pls.provisioned) {
        uint64_t room = g_pls.total_bytes > g_pls.used_bytes
                            ? g_pls.total_bytes - g_pls.used_bytes : 0u;
        info->available_free_bytes = room < g_pls.volume_free_bytes
                                         ? room : g_pls.volume_free_bytes;
    }
    ReleaseSRWLockExclusive(&g_pls.lock);
    return hr;
}

/* ------------------------------------------------------------------ */
/* the six public entry points                                        */
/* ------------------------------------------------------------------ */
gdkhost_hresult GDKHOST_CALL gdkhost_pls_get_path_size(size_t* path_size)
{
    gdkhost_hresult hr;

    if (!path_size) return GDKHOST_E_POINTER;
    *path_size = 0u;
    AcquireSRWLockExclusive(&g_pls.lock);
    hr = provision_locked();
    if (GDKHOST_SUCCEEDED(hr)) *path_size = strlen(g_pls.root) + 1u;
    ReleaseSRWLockExclusive(&g_pls.lock);
    return hr;
}

gdkhost_hresult GDKHOST_CALL gdkhost_pls_get_path(size_t path_size,
                                                  char* path,
                                                  size_t* path_used)
{
    gdkhost_hresult hr;
    size_t required;

    if (!path) return GDKHOST_E_POINTER;
    if (path_used) *path_used = 0u;

    AcquireSRWLockExclusive(&g_pls.lock);
    hr = provision_locked();
    if (GDKHOST_FAILED(hr)) {
        ReleaseSRWLockExclusive(&g_pls.lock);
        return hr;
    }
    required = strlen(g_pls.root) + 1u;
    if (path_size < required) {
        ReleaseSRWLockExclusive(&g_pls.lock);
        /* Documented PC behaviour for a short buffer. */
        return (gdkhost_hresult)HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER);
    }
    memcpy(path, g_pls.root, required);
    if (path_used) *path_used = required;
    ReleaseSRWLockExclusive(&g_pls.lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_pls_get_space_info(
    gdkhost_pls_space_info* info)
{
    gdkhost_hresult hr;
    uint64_t room;

    if (!info) return GDKHOST_E_POINTER;

    AcquireSRWLockExclusive(&g_pls.lock);
    hr = provision_locked();
    if (GDKHOST_FAILED(hr)) {
        memset(info, 0, sizeof *info);
        ReleaseSRWLockExclusive(&g_pls.lock);
        return hr;
    }
    refresh_space_locked();
    room = g_pls.total_bytes > g_pls.used_bytes
               ? g_pls.total_bytes - g_pls.used_bytes : 0u;
    info->total_bytes = g_pls.total_bytes;
    info->used_bytes = g_pls.used_bytes;
    info->total_free_bytes = g_pls.total_free_bytes;
    info->available_free_bytes = room < g_pls.total_free_bytes
                                     ? room : g_pls.total_free_bytes;
    ReleaseSRWLockExclusive(&g_pls.lock);
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_pls_mount_for_package(
    const char* package_identifier, void** mount_handle)
{
    gdkhost_hresult hr;
    char root[GDKHOST_PLS_MAX_PATH];
    int is_local;

    if (!mount_handle) return GDKHOST_E_POINTER;
    *mount_handle = NULL;
    if (!package_identifier || !package_identifier[0]) {
        return GDKHOST_E_INVALIDARG;
    }

    AcquireSRWLockExclusive(&g_pls.lock);
    hr = provision_locked();
    if (GDKHOST_SUCCEEDED(hr)) {
        is_local = strcmp(package_identifier, g_pls.title_identifier) == 0;
        copy_text(root, sizeof root, g_pls.root);
    } else {
        is_local = 0;
        root[0] = '\0';
    }
    ReleaseSRWLockExclusive(&g_pls.lock);
    if (GDKHOST_FAILED(hr)) return hr;

    if (!is_local) {
        /* Only the local title's PLS exists on the host; a console would
         * mount another title's shareable PLS.  Documented failure for a
         * PLS that does not exist. */
        gdkhost_log(2, "XPersistentLocalStorageMountForPackage: no shareable "
                       "PLS for a foreign package (FILE_NOT_FOUND)");
        return (gdkhost_hresult)HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND);
    }
    return gdkhost_xpackage_mount_root(package_identifier, root,
                                       (gdkhost_xpackage_mount_handle**)
                                           mount_handle);
}

/* PLS is not implemented on PC and the async prompt is disabled on streaming
 * servers, where it always completes with E_ABORT.  The host has no shell UI
 * to show, so it completes with E_ABORT immediately: "the user took no
 * action".  Nothing is touched except the async block's own machinery. */
static gdkhost_hresult GDKHOST_CALL pls_prompt_work(
    gdkhost_xasync_block* async_block)
{
    (void)async_block;
    return GDKHOST_E_ABORT;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_pls_prompt_user_for_space_async(uint64_t requested_bytes,
                                        gdkhost_xasync_block* async_block)
{
    if (!async_block) return GDKHOST_E_POINTER;
    gdkhost_log(2, "XPersistentLocalStoragePromptUserForSpaceAsync: PLS is not "
                   "implemented on PC; completing with E_ABORT");
    (void)requested_bytes;
    return gdkhost_xasync_run(async_block, pls_prompt_work);
}

gdkhost_hresult GDKHOST_CALL
gdkhost_pls_prompt_user_for_space_result(gdkhost_xasync_block* async_block)
{
    gdkhost_hresult hr;

    if (!async_block) return GDKHOST_E_POINTER;
    hr = gdkhost_xasync_get_status(async_block, true);
    if (GDKHOST_FAILED(hr)) return hr;
    /* The work function's result is the async result. */
    return GDKHOST_E_ABORT;
}
