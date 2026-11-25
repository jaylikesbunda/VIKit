/* host.c -- logging, version and the system-module loader. */
#include "internal.h"

#include <stdarg.h>
#include <wchar.h>

#ifndef GDKHOST_ENABLE_DIAGNOSTICS
#define GDKHOST_ENABLE_DIAGNOSTICS 0
#endif

static gdkhost_log_fn volatile g_log_fn = NULL;

const char* GDKHOST_CALL gdkhost_version(void)
{
    return "1.0.0";
}

void GDKHOST_CALL gdkhost_set_log(gdkhost_log_fn fn)
{
    InterlockedExchangePointer((PVOID volatile*)&g_log_fn, (PVOID)fn);
}

void GDKHOST_CALL gdkhost_log(int level, const char* message)
{
    gdkhost_log_fn fn = (gdkhost_log_fn)InterlockedCompareExchangePointer(
        (PVOID volatile*)&g_log_fn, NULL, NULL);
    if (!message) message = "(null)";
    if (fn) {
        fn(level, message);
        return;
    }
#if GDKHOST_ENABLE_DIAGNOSTICS
    fprintf(stderr, "gdk-host[%d]: %s\n", level, message);
#else
    (void)level;
#endif
}

void* gdkhost__load_system(const wchar_t* module_name)
{
    wchar_t path[MAX_PATH];
    UINT n;
    HMODULE module;
    DWORD err;

    if (!module_name || !module_name[0]) return NULL;

    n = GetSystemDirectoryW(path, (UINT)GDKHOST_COUNTOF(path));
    if (n == 0 || n >= GDKHOST_COUNTOF(path)) {
        gdkhost_log(0, "GetSystemDirectoryW failed or path too long");
        return NULL;
    }
    if (path[n - 1] != L'\\') {
        if (n + 1 >= GDKHOST_COUNTOF(path)) return NULL;
        path[n++] = L'\\';
        path[n] = L'\0';
    }

    /* A full path plus LOAD_LIBRARY_SEARCH_SYSTEM32 still refuses the
     * application directory.  The explicit System32 path makes the probe
     * auditable in a log. */
    {
        size_t name_len = wcslen(module_name);
        if (n + name_len >= GDKHOST_COUNTOF(path)) {
            gdkhost_log(0, "system module path too long");
            return NULL;
        }
        memcpy(path + n, module_name, (name_len + 1) * sizeof(wchar_t));
    }

    module = LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!module) {
        err = GetLastError();
        {
            char msg[512];
            snprintf(msg, sizeof msg,
                     "LoadLibraryExW failed for system module (error %lu)",
                     (unsigned long)err);
            gdkhost_log(1, msg);
        }
        return NULL;
    }
    return (void*)module;
}

void* gdkhost__symbol(void* module, const char* name)
{
    if (!module || !name) return NULL;
    return (void*)GetProcAddress((HMODULE)module, name);
}

void* gdkhost__symbol_ordinal(void* module, unsigned ordinal)
{
    if (!module || ordinal > 0xFFFFu) return NULL;
    return (void*)GetProcAddress((HMODULE)module,
                                 (LPCSTR)MAKEINTRESOURCEA(ordinal));
}

const char* gdkhost__hr_text(gdkhost_hresult hr, char* buffer, size_t size)
{
    if (!buffer || size == 0) return "";
    snprintf(buffer, size, "0x%08lX", (unsigned long)(uint32_t)hr);
    return buffer;
}

int gdkhost__readable_range(const void* address, size_t size)
{
    MEMORY_BASIC_INFORMATION mbi;
    uintptr_t cursor;
    uintptr_t end;

    if (!address || size == 0) return 0;
    cursor = (uintptr_t)address;
    if (cursor + size < cursor) return 0; /* wrap */
    end = cursor + size;

    while (cursor < end) {
        uintptr_t page_end;
        DWORD protect;

        if (VirtualQuery((const void*)cursor, &mbi, sizeof mbi) == 0) return 0;
        if (mbi.State != MEM_COMMIT) return 0;
        protect = mbi.Protect & 0xFFu;
        if ((mbi.Protect & PAGE_GUARD) != 0u) return 0;
        if (protect != PAGE_READONLY && protect != PAGE_READWRITE &&
            protect != PAGE_WRITECOPY && protect != PAGE_EXECUTE_READ &&
            protect != PAGE_EXECUTE_READWRITE &&
            protect != PAGE_EXECUTE_WRITECOPY) {
            return 0;
        }
        page_end = (uintptr_t)mbi.BaseAddress + mbi.RegionSize;
        if (page_end <= cursor) return 0;
        cursor = page_end;
    }
    return 1;
}

int gdkhost__writable_range(const void* address, size_t size)
{
    MEMORY_BASIC_INFORMATION mbi;
    uintptr_t cursor;
    uintptr_t end;

    if (!address || size == 0) return 0;
    cursor = (uintptr_t)address;
    if (cursor + size < cursor) return 0; /* wrap */
    end = cursor + size;

    while (cursor < end) {
        uintptr_t page_end;
        DWORD protect;

        if (VirtualQuery((const void*)cursor, &mbi, sizeof mbi) == 0) return 0;
        if (mbi.State != MEM_COMMIT) return 0;
        if ((mbi.Protect & PAGE_GUARD) != 0u) return 0;
        protect = mbi.Protect & 0xFFu;
        if (protect != PAGE_READWRITE && protect != PAGE_WRITECOPY &&
            protect != PAGE_EXECUTE_READWRITE &&
            protect != PAGE_EXECUTE_WRITECOPY) {
            return 0;
        }
        page_end = (uintptr_t)mbi.BaseAddress + mbi.RegionSize;
        if (page_end <= cursor) return 0;
        cursor = page_end;
    }
    return 1;
}

const char* gdkhost__safe_string(const char* src, char* dst, size_t capacity,
                                 const char* fallback)
{
    size_t written = 0;

    if (!dst || capacity == 0) return dst;
    if (!src) {
        const char* text = fallback ? fallback : "";
        size_t n = strlen(text);
        if (n >= capacity) n = capacity - 1u;
        memcpy(dst, text, n);
        dst[n] = '\0';
        return dst;
    }

    /* Walk page by page so a string that ends at the last readable byte of a
     * page never makes the host read the next (unreadable) page. */
    while (written + 1u < capacity) {
        MEMORY_BASIC_INFORMATION mbi;
        uintptr_t cursor = (uintptr_t)src + written;
        size_t remaining;
        size_t chunk;
        size_t i;

        if (VirtualQuery((const void*)cursor, &mbi, sizeof mbi) == 0) break;
        if (mbi.State != MEM_COMMIT) break;
        if ((mbi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) != 0u) break;
        if ((mbi.Protect & 0xFFu) == PAGE_NOACCESS) break;
        if ((mbi.Protect & (PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY |
                            PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE |
                            PAGE_EXECUTE_WRITECOPY)) == 0u) {
            break;
        }
        remaining = capacity - 1u - written;
        chunk = (size_t)(((uintptr_t)mbi.BaseAddress + mbi.RegionSize) - cursor);
        if (chunk == 0u) break;
        if (chunk > remaining) chunk = remaining;
        for (i = 0; i < chunk; ++i) {
            char c = ((const char*)cursor)[i];
            if (c == '\0') {
                dst[written] = '\0';
                return dst;
            }
            dst[written++] = c;
        }
    }
    dst[written] = '\0';
    if (written == 0u && fallback) {
        size_t n = strlen(fallback);
        if (n >= capacity) n = capacity - 1u;
        memcpy(dst, fallback, n);
        dst[n] = '\0';
    }
    return dst;
}
