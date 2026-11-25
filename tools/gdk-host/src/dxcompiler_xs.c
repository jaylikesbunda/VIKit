/* dxcompiler_xs.c -- forward dxcompiler_xs.dll!DxcCreateInstance to a real
 * Windows dxcompiler.dll.
 *
 * Provenance: SOURCED signature (dxcapi.h
 *   HRESULT DxcCreateInstance(REFCLSID rclsid, REFIID riid, LPVOID *ppv);
 *   HRESULT DxcCreateInstance2(IMalloc*, REFCLSID, REFIID, LPVOID*)).
 * The console module name is dxcompiler_xs.dll on Series X|S and
 * dxcompiler_x.dll on Xbox One (<testbed>/xvalkyrie-src/docs/research/
 * scarlett-imports.md); the host has only the PC dxcompiler.dll.  This is
 * platform/RAGE ABI preparation, not target title evidence.
 *
 * Why the module and the object stay where they are
 * -------------------------------------------------
 * A DXC interface returned to a title is returned UNWRAPPED, and the module
 * (plus its dxil.dll) is never freed.  Release() therefore runs DXC's own
 * destructor and frees the object with DXC's own allocator, in DXC's own
 * module, which is what a proxied or cross-heap Release broke with
 * 0xC0000374 (heap corruption) when the object was copied or freed by the
 * host's CRT.  There is no wrapper, no vtable overlay and no host-side
 * allocation of a DXC object anywhere in this file.
 *
 * Module resolution order (each step logged):
 *   1. %SystemRoot%\System32\dxcompiler.dll (the normal PC runtime location);
 *   2. %GDKHOST_DXC_PATH% (an explicit file, opt-in for tests/CI);
 *   3. the newest %ProgramFiles(x86)%\Windows Kits\10\bin\10.*\x64\
 *      dxcompiler.dll (the Windows SDK's redistributable compiler, which is
 *      where a machine without the DX runtime ships it).
 * dxil.dll from the same directory is pre-loaded by absolute path so that
 * dxcompiler's own LoadLibrary("dxil.dll") binds to it instead of searching
 * the application directory.
 *
 * A machine with no dxcompiler.dll returns GDKHOST_E_HOST_MISSING (and logs
 * where it looked).  It never returns E_NOTIMPL and never leaves a NULL with a
 * success code, because the observed console call sites ignore the HRESULT and
 * then dereference the object.
 */
#include "internal.h"
#include "gdkhost/xbox_standins.h"

#include <stdarg.h>
#include <stdlib.h>
#include <wchar.h>

typedef HRESULT (WINAPI* fn_dxc_create_instance)(const gdkhost_guid* clsid,
                                                 const gdkhost_guid* riid,
                                                 void** out);
typedef HRESULT (WINAPI* fn_dxc_create_instance2)(void* malloc_iface,
                                                  const gdkhost_guid* clsid,
                                                  const gdkhost_guid* riid,
                                                  void** out);

static SRWLOCK g_dxc_lock = SRWLOCK_INIT;
static void* g_dxc_module;               /* HMODULE, process lifetime */
#if GDKHOST_ENABLE_HOST_BACKENDS
static void* g_dxc_dxil;                 /* HMODULE, process lifetime */
#endif
static fn_dxc_create_instance g_dxc_create;
static fn_dxc_create_instance2 g_dxc_create2;
static char g_dxc_path[MAX_PATH * 2];
static int g_dxc_tried;

static void dxlog(int level, const char* fmt, ...)
{
    char line[600];
    va_list ap;
    int n = snprintf(line, sizeof line, "standin: dxcompiler_xs.dll!");
    va_start(ap, fmt);
    vsnprintf(line + n, sizeof line - (size_t)n, fmt, ap);
    va_end(ap);
    gdkhost_log(level, line);
}

#if GDKHOST_ENABLE_HOST_BACKENDS
/* Module discovery and loading are only compiled when the host backends
 * are enabled; a hermetic build never touches a DLL. */
static void wide_to_ansi(const wchar_t* wide, char* out, size_t bytes)
{
    int n;
    if (!out || bytes == 0) return;
    out[0] = '\0';
    if (!wide) return;
    n = WideCharToMultiByte(CP_UTF8, 0, wide, -1, out, (int)bytes, NULL, NULL);
    if (n <= 0) out[0] = '\0';
}

/* Append a suffix to a NUL-terminated wide buffer; 0 when it would not fit. */
static int wappend(wchar_t* buffer, size_t capacity, const wchar_t* suffix)
{
    size_t used = wcslen(buffer);
    size_t add = wcslen(suffix);
    if (used + add + 1 > capacity) return 0;
    memcpy(buffer + used, suffix, (add + 1) * sizeof(wchar_t));
    return 1;
}

/* Pre-load dxil.dll next to a chosen dxcompiler.dll.  Failure is not fatal: a
 * compile that needs DXIL signing will report it through DXC's own HRESULT. */
static void preload_dxil(const wchar_t* compiler_path)
{
    wchar_t path[MAX_PATH * 2];
    const wchar_t* slash;
    size_t keep;

    if (g_dxc_dxil || !compiler_path) return;
    slash = wcsrchr(compiler_path, L'\\');
    if (!slash) return;
    keep = (size_t)(slash - compiler_path) + 1;
    if (keep + 9 >= GDKHOST_COUNTOF(path)) return;
    memcpy(path, compiler_path, keep * sizeof(wchar_t));
    memcpy(path + keep, L"dxil.dll", 9 * sizeof(wchar_t));
    g_dxc_dxil = (void*)LoadLibraryExW(
        path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    if (g_dxc_dxil) {
        dxlog(2, "pre-loaded %ls for DXC signing", path);
    } else {
        dxlog(1, "dxil.dll not pre-loaded from %ls (error %lu); a DXIL compile "
                 "may fail with DXC's own error", path,
             (unsigned long)GetLastError());
    }
}

static int adopt_module(const wchar_t* path, const char* how)
{
    HMODULE module;
    fn_dxc_create_instance create;
    fn_dxc_create_instance2 create2;

    module = (HMODULE)LoadLibraryExW(
        path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS);
    if (!module) {
        dxlog(1, "LoadLibraryExW failed for %ls (error %lu)", path,
             (unsigned long)GetLastError());
        return 0;
    }
    create = (fn_dxc_create_instance)(void*)GetProcAddress(module, "DxcCreateInstance");
    create2 = (fn_dxc_create_instance2)(void*)GetProcAddress(module, "DxcCreateInstance2");
    if (!create && !create2) {
        dxlog(1, "%ls has no DxcCreateInstance export; ignored", path);
        FreeLibrary(module);
        return 0;
    }
    preload_dxil(path);
    g_dxc_module = (void*)module;
    g_dxc_create = create;
    g_dxc_create2 = create2;
    wide_to_ansi(path, g_dxc_path, sizeof g_dxc_path);
    dxlog(2, "using dxcompiler.dll at %s (%s)", g_dxc_path, how);
    return 1;
}

/* Newest Windows Kits 10 SDK x64 dxcompiler.dll, if any. */
static int adopt_newest_sdk(void)
{
    wchar_t root[MAX_PATH * 2];
    wchar_t pattern[MAX_PATH * 2];
    wchar_t best[MAX_PATH];
    WIN32_FIND_DATAW data;
    HANDLE find;

    root[0] = L'\0';
    if (GetEnvironmentVariableW(L"ProgramFiles(x86)", root,
                                (DWORD)GDKHOST_COUNTOF(root)) == 0) {
        if (!GetEnvironmentVariableW(L"ProgramFiles", root,
                                     (DWORD)GDKHOST_COUNTOF(root)))
            return 0;
    }
    if (!wappend(root, GDKHOST_COUNTOF(root), L"\\Windows Kits\\10\\bin"))
        return 0;
    wcscpy(pattern, root);
    if (!wappend(pattern, GDKHOST_COUNTOF(pattern), L"\\10.*")) return 0;

    best[0] = L'\0';
    find = FindFirstFileW(pattern, &data);
    if (find == INVALID_HANDLE_VALUE) return 0;
    do {
        wchar_t candidate[MAX_PATH * 2];
        if (!(data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) continue;
        wcscpy(candidate, root);
        if (!wappend(candidate, GDKHOST_COUNTOF(candidate), L"\\") ||
            !wappend(candidate, GDKHOST_COUNTOF(candidate), data.cFileName) ||
            !wappend(candidate, GDKHOST_COUNTOF(candidate),
                     L"\\x64\\dxcompiler.dll"))
            continue;
        if (GetFileAttributesW(candidate) == INVALID_FILE_ATTRIBUTES) continue;
        /* Zero-padded version directories compare correctly as text. */
        if (best[0] == L'\0' || wcscmp(data.cFileName, best) > 0) {
            wcscpy(best, data.cFileName);
        }
    } while (FindNextFileW(find, &data));
    FindClose(find);
    if (best[0] == L'\0') return 0;
    {
        wchar_t candidate[MAX_PATH * 2];
        wcscpy(candidate, root);
        if (!wappend(candidate, GDKHOST_COUNTOF(candidate), L"\\") ||
            !wappend(candidate, GDKHOST_COUNTOF(candidate), best) ||
            !wappend(candidate, GDKHOST_COUNTOF(candidate),
                     L"\\x64\\dxcompiler.dll"))
            return 0;
        return adopt_module(candidate, "Windows Kits 10 SDK");
    }
}

#endif /* GDKHOST_ENABLE_HOST_BACKENDS */

static int dxc_ensure_loaded(void)
{
    int ok = 0;
    AcquireSRWLockExclusive(&g_dxc_lock);
    if (g_dxc_module) {
        ReleaseSRWLockExclusive(&g_dxc_lock);
        return 1;
    }
    if (g_dxc_tried) {
        ReleaseSRWLockExclusive(&g_dxc_lock);
        return 0;
    }
    g_dxc_tried = 1;

#if !GDKHOST_ENABLE_HOST_BACKENDS
    /* Hermetic build: no module is loaded, and the caller gets an honest
     * "host module missing" rather than a fake success or E_NOTIMPL. */
    dxlog(2, "dxcompiler forwarding disabled by GDKHOST_ENABLE_HOST_BACKENDS=0");
    (void)ok;
    ReleaseSRWLockExclusive(&g_dxc_lock);
    return 0;
#else
    /* 1. System32 (the normal PC location). */
    {
        wchar_t path[MAX_PATH];
        UINT n = GetSystemDirectoryW(path, (UINT)GDKHOST_COUNTOF(path));
        if (n > 0 && n < GDKHOST_COUNTOF(path) &&
            wappend(path, GDKHOST_COUNTOF(path), L"\\dxcompiler.dll")) {
            ok = adopt_module(path, "System32");
        }
    }
    /* 2. An explicit file, opt-in. */
    if (!ok) {
        wchar_t path[MAX_PATH * 2];
        DWORD n = GetEnvironmentVariableW(L"GDKHOST_DXC_PATH", path,
                                          (DWORD)GDKHOST_COUNTOF(path));
        if (n > 0 && n < GDKHOST_COUNTOF(path)) {
            ok = adopt_module(path, "GDKHOST_DXC_PATH");
        }
    }
    /* 3. The Windows SDK redistributable. */
    if (!ok) ok = adopt_newest_sdk();

    if (!ok) {
        dxlog(1, "no dxcompiler.dll found (System32, GDKHOST_DXC_PATH, Windows "
                 "Kits 10 bin\\*\\x64); DxcCreateInstance returns "
                 "E_HOST_MISSING");
    }
    ReleaseSRWLockExclusive(&g_dxc_lock);
    return ok;
#endif
}

gdkhost_bool GDKHOST_CALL gdkhost_dxc_available(void)
{
    return dxc_ensure_loaded() ? GDKHOST_TRUE : GDKHOST_FALSE;
}

const char* GDKHOST_CALL gdkhost_dxc_module_path(void)
{
    return g_dxc_path;
}

gdkhost_hresult GDKHOST_CALL gdkhost_dxc_create_instance(
    const gdkhost_guid* clsid, const gdkhost_guid* riid, void** out)
{
    gdkhost_hresult hr;

    if (!out) {
        dxlog(1, "DxcCreateInstance(NULL out) -> E_POINTER");
        return GDKHOST_E_POINTER;
    }
    *out = NULL;
    if (!clsid || !riid) {
        dxlog(1, "DxcCreateInstance(NULL clsid/riid) -> E_INVALIDARG");
        return GDKHOST_E_INVALIDARG;
    }
    if (!dxc_ensure_loaded()) {
        dxlog(1, "DxcCreateInstance -> E_HOST_MISSING (no dxcompiler.dll)");
        return GDKHOST_E_HOST_MISSING;
    }
    if (g_dxc_create) {
        hr = g_dxc_create(clsid, riid, out);
    } else if (g_dxc_create2) {
        /* DxcCreateInstance2 with no IMalloc: DXC then uses its own. */
        hr = g_dxc_create2(NULL, clsid, riid, out);
    } else {
        dxlog(1, "DxcCreateInstance -> E_PROC_MISSING (no export)");
        return GDKHOST_E_PROC_MISSING;
    }
    if (GDKHOST_FAILED(hr)) {
        *out = NULL;
        dxlog(1, "DxcCreateInstance{%08lX-%04X-%04X} -> 0x%08lX",
             (unsigned long)clsid->data1, clsid->data2, clsid->data3,
             (unsigned long)(uint32_t)hr);
        return hr;
    }
    if (!*out) {
        /* A success code with no object would break the unchecked console
         * call sites; report a failure instead. */
        dxlog(0, "DxcCreateInstance returned a success code with a NULL object; "
                 "reporting E_FAIL");
        return GDKHOST_E_FAIL;
    }
    dxlog(2, "DxcCreateInstance{%08lX-%04X-%04X} -> %p via %s",
         (unsigned long)clsid->data1, clsid->data2, clsid->data3, *out,
         g_dxc_path);
    return hr;
}
