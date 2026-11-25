/* hooks.c -- loader hooks: LoadLibrary*, GetModuleHandle*, GetProcAddress,
 * GetModuleFileName*, FreeLibrary.
 *
 * The guest never reaches the host loader directly.  A requested module is
 * classified by its basename (case-insensitive):
 *
 *   provider      xgameruntime.dll -> a pseudo HMODULE for the gdk-host
 *                 runtime provider; GetProcAddress on it returns
 *                 gdkhost_rt_get_proc(name) (wrapped in an observation stub)
 *                 or NULL + ERROR_PROC_NOT_FOUND.  The real PC Gaming Services
 *                 runtime in System32 is never loaded.
 *   denied        --deny-module / --deny-network -> NULL + ERROR_MOD_NOT_FOUND
 *   console-only  d3d12_xs, xmem, xg_xs, AcpHal, xapu, XCRDAPI, dxcompiler_xs,
 *                 gameplatformservices, GameChat2, XAudio2_9 when not hosted,
 *                 and every boundary module -> NULL + ERROR_MOD_NOT_FOUND
 *   guest         the guest's own name / NULL -> the mapped image
 *   fixture       a --bind module -> the self-compiled fixture DLL
 *   passthrough   everything else -> the host loader, System32 only: a bare
 *                 name is searched in System32, a path must resolve inside
 *                 System32, anything else (e.g. a DLL beside the guest in the
 *                 package) is refused so no console module is ever run by the
 *                 OS loader outside our import binding.
 *
 * GetProcAddress on a host module still routes loader-hooked / exit /
 * unhandled-filter names to the loader's hooks, so a dynamic lookup cannot
 * bypass them.  Every decision is recorded in run.json (dynamic_loads[]).
 */
#include "gl.h"

#include <wchar.h>

typedef void* (__cdecl* fn_rt_get_proc)(const char*);
typedef void (__cdecl* fn_set_log)(void (*)(int, const char*));

static fn_rt_get_proc g_rt_get_proc;
static int* g_standin_counts;

/* ---------------------------------------------------------------- */
/* logs                                                             */
/* ---------------------------------------------------------------- */
void gl_dyn_log(const char* api, const char* module, const char* symbol,
                const char* decision, const char* detail, uint64_t result,
                uint32_t error, uint64_t caller_rva)
{
    int i;
    gl_dyn_rec* r;
    AcquireSRWLockExclusive(&g_gl.lock);
    if (!g_gl.dyn) {
        g_gl.dyn = (gl_dyn_rec*)calloc(GL_MAX_DYN, sizeof(gl_dyn_rec));
        if (!g_gl.dyn) { ReleaseSRWLockExclusive(&g_gl.lock); return; }
    }
    for (i = 0; i < g_gl.dyn_count; i++) {
        r = &g_gl.dyn[i];
        if (!strcmp(r->api, api ? api : "") && !_stricmp(r->module, module ? module : "") &&
            !strcmp(r->symbol, symbol ? symbol : "") &&
            !strcmp(r->decision, decision ? decision : "")) {
            r->count++;
            ReleaseSRWLockExclusive(&g_gl.lock);
            return;
        }
    }
    if (g_gl.dyn_count >= GL_MAX_DYN) {
        g_gl.dyn_truncated = 1;
        ReleaseSRWLockExclusive(&g_gl.lock);
        return;
    }
    r = &g_gl.dyn[g_gl.dyn_count++];
    memset(r, 0, sizeof *r);
    strncpy(r->api, api ? api : "", sizeof r->api - 1);
    strncpy(r->module, module ? module : "", sizeof r->module - 1);
    strncpy(r->symbol, symbol ? symbol : "", sizeof r->symbol - 1);
    strncpy(r->decision, decision ? decision : "", sizeof r->decision - 1);
    strncpy(r->detail, detail ? detail : "", sizeof r->detail - 1);
    r->result = result;
    r->error = error;
    r->count = 1;
    r->caller_rva = caller_rva;
    ReleaseSRWLockExclusive(&g_gl.lock);
    if (g_gl.opt.verbose) {
        gl_dbg("dyn: %s(%s%s%s) -> %s 0x%llX err=%u %s", api, module ? module : "",
               symbol && *symbol ? "!" : "", symbol ? symbol : "", decision,
               (unsigned long long)result, error, detail ? detail : "");
    }
}

void gl_standin_log(int level, const char* line)
{
    int i;
    int is_new = 0;
    if (!line) return;
    AcquireSRWLockExclusive(&g_gl.lock);
    if (!g_gl.standin) {
        g_gl.standin = (char (*)[256])calloc(GL_MAX_STANDIN, 256);
        g_standin_counts = (int*)calloc(GL_MAX_STANDIN, sizeof(int));
        if (!g_gl.standin || !g_standin_counts) { ReleaseSRWLockExclusive(&g_gl.lock); return; }
    }
    for (i = 0; i < g_gl.standin_count; i++) {
        if (!strncmp(g_gl.standin[i], line, 255)) {
            g_standin_counts[i]++;
            ReleaseSRWLockExclusive(&g_gl.lock);
            return;
        }
    }
    if (g_gl.standin_count < GL_MAX_STANDIN) {
        strncpy(g_gl.standin[g_gl.standin_count], line, 255);
        g_standin_counts[g_gl.standin_count] = 1;
        g_gl.standin_count++;
        is_new = 1;
    } else {
        g_gl.standin_truncated = 1;
    }
    ReleaseSRWLockExclusive(&g_gl.lock);
    /* Mirror each distinct gdk-host line into trace.jsonl (repeats dedup
     * above) so provider refusals -- e.g. QueryApiImpl CLSID/IID -- are
     * visible in the ordered trace, not only in the report. */
    if (is_new) gl_trace_eventf("gdkhost.log", "level=%d line=%s", level, line);
    if (g_gl.opt.verbose) gl_dbg("gdk-host: %s", line);
}

int gl_standin_count_at(int index)
{
    return (g_standin_counts && index >= 0 && index < g_gl.standin_count)
               ? g_standin_counts[index] : 0;
}

static void __cdecl standin_sink(int level, const char* line)
{
    gl_standin_log(level, line);
}

/* ---------------------------------------------------------------- */
/* helpers                                                          */
/* ---------------------------------------------------------------- */
static uint64_t caller_rva(void* ret)
{
    return gl_va_to_rva((uint64_t)(uintptr_t)ret);
}

static void basename_of(const char* path, char* out, size_t len)
{
    const char* b = path;
    const char* p;
    for (p = path; *p; p++) if (*p == '\\' || *p == '/') b = p + 1;
    strncpy(out, b, len - 1);
    out[len - 1] = '\0';
}

/* name with ".dll" appended when it has no extension */
static void with_ext(const char* base, char* out, size_t len)
{
    strncpy(out, base, len - 1);
    out[len - 1] = '\0';
    if (!strchr(base, '.') && strlen(out) + 4 < len) strcat(out, ".dll");
}

static int in_list(const char* const* list, const char* name)
{
    int i;
    for (i = 0; list[i]; i++) if (gl_ci_equal(list[i], name)) return 1;
    return 0;
}

static int xaudio_hosted(void)
{
    typedef int (__cdecl* fn_avail)(void);
    fn_avail f = g_gl.proxy_loaded
        ? (fn_avail)(void*)GetProcAddress((HMODULE)g_gl.proxy, "gdkhost_xaudio2_available") : NULL;
    return f ? f() != 0 : 0;
}

enum { C_PASS = 0, C_PROVIDER, C_DENIED, C_CONSOLE, C_GUEST, C_FIXTURE, C_COMPANION };

static int classify(const char* requested, char* base, size_t base_len, int* reason)
{
    char raw[128];
    basename_of(requested, raw, sizeof raw);
    with_ext(raw, base, base_len);
    *reason = 0;
    if (in_list(gl_provider_modules, base)) return C_PROVIDER;
    if (gl_module_denied(base, reason)) return C_DENIED;
    if (gl_is_boundary_module(base) || gl_is_boundary_module(raw)) return C_CONSOLE;
    if (in_list(gl_console_only_modules, base)) return C_CONSOLE;
    if (in_list(gl_console_unless_hosted_modules, base) && !xaudio_hosted()) return C_CONSOLE;
    if (gl_ci_equal(base, g_gl.target_name)) return C_GUEST;
    {
        gl_companion* c = gl_companion_by_name(base);
        if (c && c->mapped) return C_COMPANION;
    }
    {
        int i;
        for (i = 0; i < g_gl.opt.bind_count; i++)
            if (gl_ci_equal(base, g_gl.opt.binds[i].module)) return C_FIXTURE;
    }
    return C_PASS;
}

static int path_in_system32(const wchar_t* path)
{
    wchar_t full[MAX_PATH * 2];
    wchar_t sys[MAX_PATH];
    UINT n = GetSystemDirectoryW(sys, MAX_PATH);
    DWORD f = GetFullPathNameW(path, MAX_PATH * 2, full, NULL);
    if (!n || !f || f >= MAX_PATH * 2) return 0;
    if (_wcsnicmp(full, sys, n) != 0) return 0;
    return full[n] == L'\\';
}

static void to_wide(const char* s, wchar_t* out, int len)
{
    if (!MultiByteToWideChar(CP_ACP, 0, s, -1, out, len)) out[0] = 0;
}

static void to_narrow(const wchar_t* s, char* out, int len)
{
    if (!WideCharToMultiByte(CP_ACP, 0, s, -1, out, len, NULL, NULL)) out[0] = 0;
}

/* ---------------------------------------------------------------- */
/* provider token                                                   */
/* ---------------------------------------------------------------- */
static void make_provider_token(void)
{
    uint8_t* page;
    IMAGE_DOS_HEADER* dos;
    IMAGE_NT_HEADERS64* nt;
    DWORD old;
    if (g_gl.provider_token) return;
    page = (uint8_t*)VirtualAlloc(NULL, 0x1000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (!page) return;
    /* A readable minimal PE header so header-walking code does not fault;
     * it has no export directory, so only the hooked GetProcAddress works. */
    dos = (IMAGE_DOS_HEADER*)page;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x40;
    nt = (IMAGE_NT_HEADERS64*)(page + 0x40);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(IMAGE_OPTIONAL_HEADER64);
    nt->FileHeader.Characteristics = IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.SizeOfImage = 0x1000;
    memcpy(page + 0x200, "gdk-host xgameruntime provider token", 37);
    VirtualProtect(page, 0x1000, PAGE_READONLY, &old);
    g_gl.provider_token = page;
}

/* ---------------------------------------------------------------- */
/* guest allocation hooks (__XMemAllocationHooks__)                 */
/* ---------------------------------------------------------------- */
/* The guest exports a two-pointer block (+0x00 pAlloc, +0x08 pFree) that the
 * console's D3D12 allocates through; the title never calls
 * XMemSetAllocationHooks itself.  Read it out of the image mapped by
 * gl_map_image() and hand it to the proxy.  A guest without the export only
 * produces the present=0 trace event. */
static void register_guest_allocation_hooks(void)
{
    typedef void (__cdecl* fn_set_hooks)(void*, void*);
    fn_set_hooks set_hooks;
    void* block = NULL;
    void* p_alloc = NULL;
    void* p_free = NULL;
    int found;

    if (!g_gl.proxy_loaded || !g_gl.actual_base) return;
    set_hooks = (fn_set_hooks)(void*)GetProcAddress(
        (HMODULE)g_gl.proxy, "gdkhost_xmem_set_allocation_hooks");
    if (!set_hooks) {
        gl_trace_eventf("loader.xmem_hooks",
                        "%s!__XMemAllocationHooks__ registered=0 "
                        "reason=proxy-has-no-gdkhost_xmem_set_allocation_hooks",
                        g_gl.target_name);
        return;
    }
    found = gl_resolve_export((void*)(uintptr_t)g_gl.actual_base,
                              "__XMemAllocationHooks__", -1, &block) && block != NULL;
    if (found) {
        p_alloc = ((void**)block)[0];
        p_free = ((void**)block)[1];
    }
    if (found && p_alloc && p_free) {
        set_hooks(p_alloc, p_free);
        gl_trace_eventf("loader.xmem_hooks",
                        "%s!__XMemAllocationHooks__ pAlloc=0x%X pFree=0x%X "
                        "registered=1", g_gl.target_name,
                        (unsigned)(uintptr_t)p_alloc, (unsigned)(uintptr_t)p_free);
        return;
    }
    gl_trace_eventf("loader.xmem_hooks",
                    "%s!__XMemAllocationHooks__ present=%d pAlloc=0x%X pFree=0x%X "
                    "registered=0", g_gl.target_name, found,
                    (unsigned)(uintptr_t)p_alloc, (unsigned)(uintptr_t)p_free);
}

void gl_hooks_init(void)
{
    make_provider_token();
    if (g_gl.proxy_loaded) {
        fn_set_log set_log = (fn_set_log)(void*)GetProcAddress((HMODULE)g_gl.proxy, "gdkhost_set_log");
        g_rt_get_proc = (fn_rt_get_proc)(void*)GetProcAddress((HMODULE)g_gl.proxy,
                                                              "gdkhost_rt_get_proc");
        if (set_log) set_log(standin_sink);
        {
            typedef void (WINAPI *fn_set_path_mapper)(
                int (*mapper)(const wchar_t*, wchar_t*, size_t));
            fn_set_path_mapper set_path_mapper = (fn_set_path_mapper)(void*)GetProcAddress(
                (HMODULE)g_gl.proxy, "gdkhost_dstorage_set_path_mapper");
            if (set_path_mapper && g_gl.drive_map_active)
                set_path_mapper(gl_drive_map_path_w);
        }
        if (!g_rt_get_proc) gl_add_note("gdk-host proxy has no gdkhost_rt_get_proc: "
                                        "xgameruntime.dll lookups will fail");
    }
    register_guest_allocation_hooks();
}

/* ---------------------------------------------------------------- */
/* LoadLibrary                                                      */
/* ---------------------------------------------------------------- */
static HMODULE do_load(const char* api, const char* name_a, const wchar_t* name_w,
                       HANDLE file, DWORD flags, void* ret)
{
    char requested[MAX_PATH * 2];
    char base[160];
    wchar_t wide[MAX_PATH * 2];
    int reason = 0;
    int cls;
    HMODULE h = NULL;
    char detail[160];
    detail[0] = '\0';

    if (name_w) {
        wcsncpy(wide, name_w, MAX_PATH * 2 - 1);
        wide[MAX_PATH * 2 - 1] = 0;
        to_narrow(wide, requested, sizeof requested);
    } else if (name_a) {
        strncpy(requested, name_a, sizeof requested - 1);
        requested[sizeof requested - 1] = '\0';
        to_wide(requested, wide, MAX_PATH * 2);
    } else {
        SetLastError(ERROR_INVALID_PARAMETER);
        gl_dyn_log(api, "(null)", "", "invalid", "", 0, ERROR_INVALID_PARAMETER, caller_rva(ret));
        return NULL;
    }
    {
        /* A console path handed to LoadLibrary is remapped before the module
         * policy sees it, so G:\mods\x.dll means the host directory. */
        char mapped[MAX_PATH * 2];
        if (gl_drive_map_path(requested, mapped, sizeof mapped)) {
            strncpy(requested, mapped, sizeof requested - 1);
            requested[sizeof requested - 1] = '\0';
            to_wide(requested, wide, MAX_PATH * 2);
            gl_dyn_log(api, requested, "", "drive_map",
                       "path remapped before module classification", 0, 0,
                       caller_rva(ret));
        }
    }
    cls = classify(requested, base, sizeof base, &reason);
    switch (cls) {
    case C_PROVIDER:
        g_gl.provider_loaded = 1;
        gl_dyn_log(api, base, "", "provider", "gdk-host runtime provider token (real PC runtime not loaded)",
                   (uint64_t)(uintptr_t)g_gl.provider_token, 0, caller_rva(ret));
        SetLastError(0);
        return (HMODULE)g_gl.provider_token;
    case C_DENIED:
        gl_dyn_log(api, base, "", "denied",
                   reason == GL_REASON_DENY_NETWORK ? "--deny-network" : "--deny-module",
                   0, ERROR_MOD_NOT_FOUND, caller_rva(ret));
        SetLastError(ERROR_MOD_NOT_FOUND);
        return NULL;
    case C_CONSOLE:
        gl_dyn_log(api, base, "", "refused", "console-only module; no host equivalent is loaded",
                   0, ERROR_MOD_NOT_FOUND, caller_rva(ret));
        SetLastError(ERROR_MOD_NOT_FOUND);
        return NULL;
    case C_GUEST:
        gl_dyn_log(api, base, "", "guest", "the mapped guest image",
                   g_gl.actual_base, 0, caller_rva(ret));
        return (HMODULE)(uintptr_t)g_gl.actual_base;
    case C_FIXTURE: {
        void* fh = NULL;
        if (gl_load_fixture_module(base, &fh)) {
            gl_dyn_log(api, base, "", "fixture", "--bind fixture module", (uint64_t)(uintptr_t)fh,
                       0, caller_rva(ret));
            return (HMODULE)fh;
        }
        gl_dyn_log(api, base, "", "fixture-failed", "", 0, ERROR_MOD_NOT_FOUND, caller_rva(ret));
        SetLastError(ERROR_MOD_NOT_FOUND);
        return NULL;
    }
    case C_COMPANION: {
        gl_companion* c = gl_companion_by_name(base);
        if (c && c->mapped) {
            gl_dyn_log(api, base, "", "companion", "already mapped by the loader",
                       c->base, 0, caller_rva(ret));
            return (HMODULE)(uintptr_t)c->base;
        }
        break;
    }
    default:
        break;
    }

    /* A DLL beside the guest (or in an allowed search path) is mapped by us,
     * not handed to the OS loader.  A bare name only; an arbitrary path is
     * still refused below. */
    if (g_gl.opt.companion_dlls && !strchr(requested, '\\') &&
        !strchr(requested, '/')) {
        char cpath[MAX_PATH * 2];
        if (gl_companion_file_exists(base, cpath, sizeof cpath)) {
            char why[320];
            if (gl_companion_map_and_bind(base, why, sizeof why)) {
                gl_companion* c = gl_companion_by_name(base);
                if (c && c->mapped) {
                    gl_dyn_log(api, base, "", "companion",
                               "mapped from the guest directory",
                               c->base, 0, caller_rva(ret));
                    return (HMODULE)(uintptr_t)c->base;
                }
            }
            gl_dyn_log(api, base, "", "companion-refused", why, 0,
                       ERROR_MOD_NOT_FOUND, caller_rva(ret));
            SetLastError(ERROR_MOD_NOT_FOUND);
            return NULL;
        }
    }

    /* passthrough, System32 only */
    {
        DWORD keep = flags & (LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE |
                              LOAD_LIBRARY_AS_IMAGE_RESOURCE | DONT_RESOLVE_DLL_REFERENCES |
                              LOAD_IGNORE_CODE_AUTHZ_LEVEL);
        int has_path = strchr(requested, '\\') || strchr(requested, '/');
        if (has_path && !path_in_system32(wide)) {
            snprintf(detail, sizeof detail, "refused: path outside System32 (%.120s)", requested);
            gl_dyn_log(api, base, "", "refused-path", detail, 0, ERROR_MOD_NOT_FOUND, caller_rva(ret));
            SetLastError(ERROR_MOD_NOT_FOUND);
            return NULL;
        }
        (void)file;
        h = LoadLibraryExW(wide, NULL, keep | (has_path ? 0 : LOAD_LIBRARY_SEARCH_SYSTEM32));
        if (!h && !has_path && !strchr(requested, '.')) {
            wchar_t w2[MAX_PATH * 2];
            _snwprintf(w2, MAX_PATH * 2 - 1, L"%ls.dll", wide);
            w2[MAX_PATH * 2 - 1] = 0;
            h = LoadLibraryExW(w2, NULL, keep | LOAD_LIBRARY_SEARCH_SYSTEM32);
        }
        {
            DWORD err = h ? 0 : GetLastError();
            snprintf(detail, sizeof detail, "host loader (System32), flags 0x%lX -> 0x%lX",
                     (unsigned long)flags, (unsigned long)(keep | (has_path ? 0 : LOAD_LIBRARY_SEARCH_SYSTEM32)));
            gl_dyn_log(api, base, "", "passthrough", detail, (uint64_t)(uintptr_t)h, err,
                       caller_rva(ret));
            if (!h) SetLastError(err);
        }
    }
    return h;
}

static HMODULE WINAPI hk_LoadLibraryA(LPCSTR name)
{ return do_load("LoadLibraryA", name, NULL, NULL, 0, __builtin_return_address(0)); }
static HMODULE WINAPI hk_LoadLibraryW(LPCWSTR name)
{ return do_load("LoadLibraryW", NULL, name, NULL, 0, __builtin_return_address(0)); }
static HMODULE WINAPI hk_LoadLibraryExA(LPCSTR name, HANDLE f, DWORD flags)
{ return do_load("LoadLibraryExA", name, NULL, f, flags, __builtin_return_address(0)); }
static HMODULE WINAPI hk_LoadLibraryExW(LPCWSTR name, HANDLE f, DWORD flags)
{ return do_load("LoadLibraryExW", NULL, name, f, flags, __builtin_return_address(0)); }

/* ---------------------------------------------------------------- */
/* GetModuleHandle                                                  */
/* ---------------------------------------------------------------- */
static HMODULE do_get_handle(const char* api, const char* name_a, const wchar_t* name_w,
                             DWORD ex_flags, int use_ex, void* ret, int* handled)
{
    char requested[MAX_PATH * 2];
    char base[160];
    int reason = 0, cls;
    *handled = 1;
    if (!name_a && !name_w) {
        return (HMODULE)(uintptr_t)g_gl.actual_base;
    }
    if (name_w) to_narrow(name_w, requested, sizeof requested);
    else { strncpy(requested, name_a, sizeof requested - 1); requested[sizeof requested - 1] = 0; }
    cls = classify(requested, base, sizeof base, &reason);
    switch (cls) {
    case C_PROVIDER:
        if (g_gl.provider_loaded) {
            gl_dyn_log(api, base, "", "provider", "", (uint64_t)(uintptr_t)g_gl.provider_token, 0,
                       caller_rva(ret));
            return (HMODULE)g_gl.provider_token;
        }
        gl_dyn_log(api, base, "", "provider-not-loaded", "", 0, ERROR_MOD_NOT_FOUND, caller_rva(ret));
        SetLastError(ERROR_MOD_NOT_FOUND);
        return NULL;
    case C_DENIED:
    case C_CONSOLE:
        gl_dyn_log(api, base, "", cls == C_DENIED ? "denied" : "refused", "", 0,
                   ERROR_MOD_NOT_FOUND, caller_rva(ret));
        SetLastError(ERROR_MOD_NOT_FOUND);
        return NULL;
    case C_GUEST:
        return (HMODULE)(uintptr_t)g_gl.actual_base;
    case C_COMPANION: {
        gl_companion* c = gl_companion_by_name(base);
        if (c && c->mapped) {
            gl_dyn_log(api, base, "", "companion", "", c->base, 0, caller_rva(ret));
            return (HMODULE)(uintptr_t)c->base;
        }
        break;
    }
    default:
        break;
    }
    (void)ex_flags;
    (void)use_ex;
    *handled = 0;
    return NULL;
}

static HMODULE WINAPI hk_GetModuleHandleA(LPCSTR name)
{
    int handled;
    HMODULE h = do_get_handle("GetModuleHandleA", name, NULL, 0, 0, __builtin_return_address(0), &handled);
    if (handled) return h;
    h = GetModuleHandleA(name);
    gl_dyn_log("GetModuleHandleA", name, "", "passthrough", "", (uint64_t)(uintptr_t)h,
               h ? 0 : GetLastError(), caller_rva(__builtin_return_address(0)));
    return h;
}

static HMODULE WINAPI hk_GetModuleHandleW(LPCWSTR name)
{
    int handled;
    HMODULE h = do_get_handle("GetModuleHandleW", NULL, name, 0, 0, __builtin_return_address(0), &handled);
    char narrow[MAX_PATH];
    if (handled) return h;
    h = GetModuleHandleW(name);
    to_narrow(name, narrow, sizeof narrow);
    gl_dyn_log("GetModuleHandleW", narrow, "", "passthrough", "", (uint64_t)(uintptr_t)h,
               h ? 0 : GetLastError(), caller_rva(__builtin_return_address(0)));
    return h;
}

static BOOL WINAPI hk_GetModuleHandleExA(DWORD flags, LPCSTR name, HMODULE* out)
{
    int handled;
    HMODULE h;
    if (!out) { SetLastError(ERROR_INVALID_PARAMETER); return FALSE; }
    *out = NULL;
    if (flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS) {
        gl_module_info info;
        if (gl_module_for_address((uint64_t)(uintptr_t)name, &info)) {
            *out = (HMODULE)(uintptr_t)info.base;
            SetLastError(0);
            gl_dyn_log("GetModuleHandleExA", info.name, "", "guest-address",
                       info.is_companion ? "companion DLL mapped by the loader"
                                         : "the mapped guest image",
                       info.base, 0, caller_rva(__builtin_return_address(0)));
            return TRUE;
        }
        if (name == (LPCSTR)g_gl.provider_token) {
            *out = (HMODULE)g_gl.provider_token;
            SetLastError(0);
            return TRUE;
        }
        return GetModuleHandleExA(flags, name, out);
    }
    h = do_get_handle("GetModuleHandleExA", name, NULL, flags, 1, __builtin_return_address(0), &handled);
    if (handled) { *out = h; return h != NULL; }
    return GetModuleHandleExA(flags, name, out);
}

static BOOL WINAPI hk_GetModuleHandleExW(DWORD flags, LPCWSTR name, HMODULE* out)
{
    int handled;
    HMODULE h;
    if (!out) { SetLastError(ERROR_INVALID_PARAMETER); return FALSE; }
    *out = NULL;
    if (flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS) {
        gl_module_info info;
        if (gl_module_for_address((uint64_t)(uintptr_t)name, &info)) {
            *out = (HMODULE)(uintptr_t)info.base;
            SetLastError(0);
            gl_dyn_log("GetModuleHandleExW", info.name, "", "guest-address",
                       info.is_companion ? "companion DLL mapped by the loader"
                                         : "the mapped guest image",
                       info.base, 0, caller_rva(__builtin_return_address(0)));
            return TRUE;
        }
        if ((const void*)name == g_gl.provider_token) {
            *out = (HMODULE)g_gl.provider_token;
            SetLastError(0);
            return TRUE;
        }
        return GetModuleHandleExW(flags, name, out);
    }
    h = do_get_handle("GetModuleHandleExW", NULL, name, flags, 1, __builtin_return_address(0), &handled);
    if (handled) { *out = h; return h != NULL; }
    return GetModuleHandleExW(flags, name, out);
}

/* RtlPcToFileHeader is the stack-walk/symbolizer primitive: it must attribute
 * a PC inside a manually mapped image to that image, not to guest-loader.exe
 * (or to nothing).  Host modules still go to ntdll's implementation. */
typedef PVOID (WINAPI* fn_pc_to_header)(PVOID, PVOID*);

static PVOID WINAPI hk_RtlPcToFileHeader(PVOID pc, PVOID* base)
{
    gl_module_info info;
    static fn_pc_to_header real;
    void* ret = __builtin_return_address(0);
    if (gl_module_for_address((uint64_t)(uintptr_t)pc, &info)) {
        if (base) *base = (PVOID)(uintptr_t)info.base;
        gl_dyn_log("RtlPcToFileHeader", info.name, "", "guest-address",
                   info.is_companion ? "companion DLL mapped by the loader"
                                     : "the mapped guest image",
                   info.base, 0, caller_rva(ret));
        return (PVOID)(uintptr_t)info.base;
    }
    if (!real) {
        HMODULE ntdll = GetModuleHandleA("ntdll.dll");
        real = ntdll ? (fn_pc_to_header)(void*)GetProcAddress(ntdll, "RtlPcToFileHeader")
                     : NULL;
    }
    if (real) return real(pc, base);
    if (base) *base = NULL;
    return NULL;
}

/* ---------------------------------------------------------------- */
/* GetProcAddress                                                   */
/* ---------------------------------------------------------------- */
typedef struct cached_proc { char name[96]; void* stub; } cached_proc;
static cached_proc g_provider_cache[32];
static int g_provider_cache_count;

int gl_special_target(const char* symbol, void** target, int* binding);

static FARPROC WINAPI hk_GetProcAddress(HMODULE h, LPCSTR name)
{
    void* ret = __builtin_return_address(0);
    char sym[128];
    char mod[160];
    int is_ordinal = ((uintptr_t)name >> 16) == 0;

    if (is_ordinal) snprintf(sym, sizeof sym, "#%u", (unsigned)(uintptr_t)name);
    else if (name) { strncpy(sym, name, sizeof sym - 1); sym[sizeof sym - 1] = 0; }
    else strcpy(sym, "(null)");

    if (h && (void*)h == g_gl.provider_token) {
        void* fn = NULL;
        void* stub = NULL;
        int i;
        if (!is_ordinal && name && g_rt_get_proc) fn = g_rt_get_proc(name);
        if (!fn) {
            gl_dyn_log("GetProcAddress", "xgameruntime.dll", sym, "provider-missing",
                       "not served by the gdk-host provider", 0, ERROR_PROC_NOT_FOUND, caller_rva(ret));
            gl_trace_eventf("loader.provider_missing",
                            "xgameruntime.dll!%s caller=0x%X", sym, caller_rva(ret));
            SetLastError(ERROR_PROC_NOT_FOUND);
            return NULL;
        }
        AcquireSRWLockExclusive(&g_gl.lock);
        for (i = 0; i < g_provider_cache_count; i++)
            if (!strcmp(g_provider_cache[i].name, sym)) { stub = g_provider_cache[i].stub; break; }
        ReleaseSRWLockExclusive(&g_gl.lock);
        if (!stub) {
            int stage = (strncmp(sym, "InitializeApiImpl", 17) == 0) ? GL_STAGE_XGAME_INIT : -1;
            stub = gl_observed_stub("xgameruntime.dll", sym, GL_BIND_HOSTED, fn, stage);
            if (!stub) stub = fn;
            AcquireSRWLockExclusive(&g_gl.lock);
            if (g_provider_cache_count < 32) {
                strncpy(g_provider_cache[g_provider_cache_count].name, sym, 95);
                g_provider_cache[g_provider_cache_count].stub = stub;
                g_provider_cache_count++;
            }
            ReleaseSRWLockExclusive(&g_gl.lock);
        }
        gl_dyn_log("GetProcAddress", "xgameruntime.dll", sym, "provider",
                   "gdkhost_rt_get_proc", (uint64_t)(uintptr_t)stub, 0, caller_rva(ret));
        return (FARPROC)stub;
    }

    if (!h || (uint64_t)(uintptr_t)h == g_gl.actual_base) {
        void* out = NULL;
        if (gl_resolve_export((void*)(uintptr_t)g_gl.actual_base, is_ordinal ? NULL : name,
                              is_ordinal ? (int)(uintptr_t)name : -1, &out) && out) {
            gl_dyn_log("GetProcAddress", g_gl.target_name, sym, "guest", "guest export",
                       (uint64_t)(uintptr_t)out, 0, caller_rva(ret));
            return (FARPROC)out;
        }
        gl_dyn_log("GetProcAddress", g_gl.target_name, sym, "guest-missing", "", 0,
                   ERROR_PROC_NOT_FOUND, caller_rva(ret));
        gl_trace_eventf("loader.gpa_miss", "%s!%s decision=guest-missing caller=0x%X",
                        g_gl.target_name, sym, caller_rva(ret));
        SetLastError(ERROR_PROC_NOT_FOUND);
        return NULL;
    }

    {
        gl_companion* c = gl_companion_by_handle(h);
        if (c) {
            void* out = NULL;
            if (!is_ordinal && name) {
                void* target = NULL;
                int binding = 0;
                if (gl_special_target(name, &target, &binding)) {
                    void* stub = gl_observed_stub(c->name, sym, binding, target, -1);
                    gl_dyn_log("GetProcAddress", c->name, sym, "loader-hook",
                               "dynamic lookup routed to the loader's hook",
                               (uint64_t)(uintptr_t)stub, 0, caller_rva(ret));
                    return (FARPROC)(stub ? stub : target);
                }
            }
            if (gl_resolve_export((void*)(uintptr_t)c->base,
                                  is_ordinal ? NULL : name,
                                  is_ordinal ? (int)(uintptr_t)name : -1, &out) && out) {
                gl_dyn_log("GetProcAddress", c->name, sym, "companion",
                           "export of a companion DLL mapped by the loader",
                           (uint64_t)(uintptr_t)out, 0, caller_rva(ret));
                return (FARPROC)out;
            }
            gl_dyn_log("GetProcAddress", c->name, sym, "companion-missing", "", 0,
                       ERROR_PROC_NOT_FOUND, caller_rva(ret));
            gl_trace_eventf("loader.gpa_miss",
                            "%s!%s decision=companion-missing caller=0x%X",
                            c->name, sym, caller_rva(ret));
            SetLastError(ERROR_PROC_NOT_FOUND);
            return NULL;
        }
    }

    {
        char path[MAX_PATH];
        int reason = 0;
        if (GetModuleFileNameA(h, path, sizeof path)) {
            char raw[160];
            basename_of(path, raw, sizeof raw);
            with_ext(raw, mod, sizeof mod);
        } else {
            snprintf(mod, sizeof mod, "%p", (void*)h);
        }
        if (gl_module_denied(mod, &reason)) {
            gl_dyn_log("GetProcAddress", mod, sym, "denied", "", 0, ERROR_PROC_NOT_FOUND, caller_rva(ret));
            gl_trace_eventf("loader.gpa_miss", "%s!%s decision=denied caller=0x%X",
                            mod, sym, caller_rva(ret));
            SetLastError(ERROR_PROC_NOT_FOUND);
            return NULL;
        }
    }
    if (!is_ordinal && name) {
        void* target = NULL;
        int binding = 0;
        if (gl_special_target(name, &target, &binding)) {
            void* stub = gl_observed_stub(mod, sym, binding, target, -1);
            gl_dyn_log("GetProcAddress", mod, sym, "loader-hook",
                       "dynamic lookup routed to the loader's hook", (uint64_t)(uintptr_t)stub, 0,
                       caller_rva(ret));
            return (FARPROC)(stub ? stub : target);
        }
    }
    {
        FARPROC p = GetProcAddress(h, name);
        gl_dyn_log("GetProcAddress", mod, sym, "passthrough", "", (uint64_t)(uintptr_t)p,
                   p ? 0 : GetLastError(), caller_rva(ret));
        if (!p) gl_trace_eventf("loader.gpa_miss",
                                "%s!%s decision=passthrough caller=0x%X",
                                mod, sym, caller_rva(ret));
        return p;
    }
}

/* ---------------------------------------------------------------- */
/* GetModuleFileName / FreeLibrary                                  */
/* ---------------------------------------------------------------- */
static DWORD copy_name_a(const char* src, LPSTR buf, DWORD size)
{
    size_t n = strlen(src);
    if (!buf || size == 0) { SetLastError(ERROR_INSUFFICIENT_BUFFER); return 0; }
    if (n >= size) {
        memcpy(buf, src, size - 1);
        buf[size - 1] = 0;
        SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return size;
    }
    memcpy(buf, src, n + 1);
    SetLastError(0);
    return (DWORD)n;
}

static const char* drive_dir_for(char letter);

static void synthetic_name(HMODULE h, char* out, size_t len)
{
    if ((void*)h == g_gl.provider_token) {
        char dir[MAX_PATH];
        char* slash;
        strncpy(dir, g_gl.proxy_path, sizeof dir - 1);
        dir[sizeof dir - 1] = 0;
        slash = strrchr(dir, '\\');
        if (slash) *slash = 0;
        snprintf(out, len, "%s\\xgameruntime.dll", dir);
    } else if (g_gl.drive_map_active && drive_dir_for('G') && g_gl.target_name[0]) {
        /* The title derives its content root from its own module path and
         * expects the console drive (G:\<exe>), not the host path. */
        snprintf(out, len, "G:\\%s", g_gl.target_name);
    } else {
        snprintf(out, len, "%s", g_gl.target_path);
    }
}

static DWORD WINAPI hk_GetModuleFileNameA(HMODULE h, LPSTR buf, DWORD size)
{
    gl_companion* c = gl_companion_by_handle(h);
    if (c) return copy_name_a(c->path, buf, size);
    if (!h || (uint64_t)(uintptr_t)h == g_gl.actual_base || (void*)h == g_gl.provider_token) {
        char name[MAX_PATH * 2];
        synthetic_name(h, name, sizeof name);
        return copy_name_a(name, buf, size);
    }
    return GetModuleFileNameA(h, buf, size);
}

static DWORD WINAPI hk_GetModuleFileNameW(HMODULE h, LPWSTR buf, DWORD size)
{
    gl_companion* c = gl_companion_by_handle(h);
    if (c) {
        wchar_t wide[MAX_PATH * 2];
        size_t n;
        to_wide(c->path, wide, MAX_PATH * 2);
        n = wcslen(wide);
        if (!buf || size == 0) { SetLastError(ERROR_INSUFFICIENT_BUFFER); return 0; }
        if (n >= size) {
            memcpy(buf, wide, (size - 1) * sizeof(wchar_t));
            buf[size - 1] = 0;
            SetLastError(ERROR_INSUFFICIENT_BUFFER);
            return size;
        }
        memcpy(buf, wide, (n + 1) * sizeof(wchar_t));
        SetLastError(0);
        return (DWORD)n;
    }
    if (!h || (uint64_t)(uintptr_t)h == g_gl.actual_base || (void*)h == g_gl.provider_token) {
        char name[MAX_PATH * 2];
        wchar_t wide[MAX_PATH * 2];
        size_t n;
        synthetic_name(h, name, sizeof name);
        to_wide(name, wide, MAX_PATH * 2);
        n = wcslen(wide);
        if (!buf || size == 0) { SetLastError(ERROR_INSUFFICIENT_BUFFER); return 0; }
        if (n >= size) {
            memcpy(buf, wide, (size - 1) * sizeof(wchar_t));
            buf[size - 1] = 0;
            SetLastError(ERROR_INSUFFICIENT_BUFFER);
            return size;
        }
        memcpy(buf, wide, (n + 1) * sizeof(wchar_t));
        SetLastError(0);
        return (DWORD)n;
    }
    return GetModuleFileNameW(h, buf, size);
}

/* ---------------------------------------------------------------- */
/* command line                                                     */
/* ---------------------------------------------------------------- */
/* The guest CRT asks for its command line; passing the host's through
 * would hand the title the loader's own argv ("guest-loader.exe run ./...
 * --out ..."), which the engine parses as its settings/root string.  The
 * guest gets the console form instead: "G:\\<exe>". */
static const char* guest_command_line_a(void)
{
    static char line[MAX_PATH * 3];
    if (!line[0]) {
        if (g_gl.drive_map_active && drive_dir_for('G') && g_gl.target_name[0])
            snprintf(line, sizeof line, "\"G:\\%s\"", g_gl.target_name);
        else
            snprintf(line, sizeof line, "\"%s\"", g_gl.target_path);
    }
    return line;
}

static LPSTR WINAPI hk_GetCommandLineA(void)
{
    const char* line = guest_command_line_a();
    gl_trace_eventf("loader.command_line", "%s", line);
    return (LPSTR)line;
}

static LPWSTR WINAPI hk_GetCommandLineW(void)
{
    static wchar_t wide[MAX_PATH * 3];
    if (!wide[0]) to_wide(guest_command_line_a(), wide, MAX_PATH * 3);
    gl_trace_eventf("loader.command_line", "%s", guest_command_line_a());
    return wide;
}

static BOOL WINAPI hk_FreeLibrary(HMODULE h)
{
    if (gl_companion_by_handle(h)) return TRUE;
    if ((void*)h == g_gl.provider_token || (uint64_t)(uintptr_t)h == g_gl.actual_base) return TRUE;
    return FreeLibrary(h);
}

/* ---------------------------------------------------------------- */
/* --map-drive                                                      */
/* ---------------------------------------------------------------- */
int gl_drive_map_active(void)
{
    return g_gl.drive_map_active;
}

static const char* drive_dir_for(char letter)
{
    int i;
    if (letter >= 'a' && letter <= 'z') letter = (char)(letter - 'a' + 'A');
    for (i = 0; i < g_gl.opt.drive_count && i < GL_MAX_DRIVES; i++) {
        char want = g_gl.opt.drives[i].letter;
        if (want >= 'a' && want <= 'z') want = (char)(want - 'a' + 'A');
        if (want == letter && g_gl.drive_dirs[i][0]) return g_gl.drive_dirs[i];
    }
    return NULL;
}

int gl_drive_map_path(const char* in, char* out, size_t outlen)
{
    const char* dir;
    const char* p = in;
    const char* prefix = "";
    if (!g_gl.drive_map_active || !in || !out || outlen == 0) return 0;
    /* A \\?\ path skips Win32 normalization but still names a drive; keep
     * the prefix and remap the drive letter behind it. */
    if (in[0] == '\\' && in[1] == '\\' && in[2] == '?' && in[3] == '\\') {
        prefix = "\\\\?\\";
        p = in + 4;
    }
    if (!((p[0] >= 'A' && p[0] <= 'Z') || (p[0] >= 'a' && p[0] <= 'z')))
        return 0;
    if (p[1] != ':' || (p[2] != '\\' && p[2] != '/')) return 0;
    dir = drive_dir_for(p[0]);
    if (!dir) return 0;
    _snprintf(out, outlen - 1, "%s%s%s", prefix, dir, p + 2);
    out[outlen - 1] = '\0';
    return 1;
}

int gl_drive_map_path_w(const wchar_t* in, wchar_t* out, size_t outlen)
{
    const char* dir;
    const wchar_t* p = in;
    const wchar_t* prefix = L"";
    wchar_t wdir[MAX_PATH];
    if (!g_gl.drive_map_active || !in || !out || outlen == 0) return 0;
    if (in[0] == L'\\' && in[1] == L'\\' && in[2] == L'?' && in[3] == L'\\') {
        prefix = L"\\\\?\\";
        p = in + 4;
    }
    if (!((p[0] >= L'A' && p[0] <= L'Z') || (p[0] >= L'a' && p[0] <= L'z')))
        return 0;
    if (p[1] != L':' || (p[2] != L'\\' && p[2] != L'/')) return 0;
    dir = drive_dir_for((char)p[0]);
    if (!dir) return 0;
    to_wide(dir, wdir, MAX_PATH);
    _snwprintf(out, outlen - 1, L"%ls%ls%ls", prefix, wdir, p + 2);
    out[outlen - 1] = 0;
    return 1;
}

/* UTF-8 form of a guest path, for the trace (guest paths are console
 * strings; ASCII is the common case, anything else is best-effort). */
static void wide_to_utf8(const wchar_t* in, char* out, size_t n)
{
    int r;
    if (!out || n == 0) return;
    out[0] = '\0';
    if (!in) return;
    r = WideCharToMultiByte(CP_UTF8, 0, in, -1, out, (int)n, NULL, NULL);
    if (r <= 0) out[0] = '\0';
}

/* Every file-API call lands here: the guest path, the host path it became
 * (or "(unmapped)"), the result and the error. */
static void file_trace(const char* api, const char* orig, const char* mapped,
                       uint64_t result, uint32_t error)
{
    gl_trace_eventf("loader.file",
                    "api=%s path=%s host=%s result=0x%llX err=%u",
                    api, orig && orig[0] ? orig : "(null)",
                    mapped && mapped[0] ? mapped : "(unmapped)",
                    (unsigned long long)result, error);
}

#define DRIVE_LOG_A(api, original, mapped, result, error)                    \
    gl_dyn_log(api, original, "", "drive_map", mapped,                       \
               (uint64_t)(uintptr_t)(result), (uint32_t)(error),             \
               caller_rva(__builtin_return_address(0)))

static HANDLE WINAPI hk_CreateFileA(LPCSTR n, DWORD a, DWORD s, LPSECURITY_ATTRIBUTES sa,
                                   DWORD d, DWORD f, HANDLE t)
{
    char m[MAX_PATH * 2];
    int mapped = n && gl_drive_map_path(n, m, sizeof m);
    HANDLE h = CreateFileA(mapped ? m : n, a, s, sa, d, f, t);
    uint32_t err = h == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    DRIVE_LOG_A("CreateFileA", n ? n : "(null)", mapped ? m : "(unmapped)", h, err);
    file_trace("CreateFileA", n, mapped ? m : NULL, (uint64_t)(uintptr_t)h, err);
    return h;
}

static HANDLE WINAPI hk_CreateFileW(LPCWSTR n, DWORD a, DWORD s, LPSECURITY_ATTRIBUTES sa,
                                   DWORD d, DWORD f, HANDLE t)
{
    wchar_t m[MAX_PATH * 2];
    char u8[MAX_PATH * 4], mu8[MAX_PATH * 4];
    int mapped = n && gl_drive_map_path_w(n, m, MAX_PATH * 2);
    HANDLE h = CreateFileW(mapped ? m : n, a, s, sa, d, f, t);
    uint32_t err = h == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    wide_to_utf8(n, u8, sizeof u8);
    if (mapped) wide_to_utf8(m, mu8, sizeof mu8);
    DRIVE_LOG_A("CreateFileW", u8, mapped ? mu8 : "(unmapped)", h, err);
    file_trace("CreateFileW", u8, mapped ? mu8 : NULL, (uint64_t)(uintptr_t)h, err);
    return h;
}

static HANDLE WINAPI hk_CreateFile2(LPCWSTR n, DWORD a, DWORD s, DWORD d,
                                    LPCREATEFILE2_EXTENDED_PARAMETERS p)
{
    wchar_t m[MAX_PATH * 2];
    char u8[MAX_PATH * 4], mu8[MAX_PATH * 4];
    int mapped = n && gl_drive_map_path_w(n, m, MAX_PATH * 2);
    HANDLE h = CreateFile2(mapped ? m : n, a, s, d, p);
    uint32_t err = h == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    wide_to_utf8(n, u8, sizeof u8);
    if (mapped) wide_to_utf8(m, mu8, sizeof mu8);
    DRIVE_LOG_A("CreateFile2", u8, mapped ? mu8 : "(unmapped)", h, err);
    file_trace("CreateFile2", u8, mapped ? mu8 : NULL, (uint64_t)(uintptr_t)h, err);
    return h;
}

static DWORD WINAPI hk_GetFileAttributesA(LPCSTR n)
{
    char m[MAX_PATH * 2];
    int mapped = n && gl_drive_map_path(n, m, sizeof m);
    DWORD r = GetFileAttributesA(mapped ? m : n);
    uint32_t err = r == INVALID_FILE_ATTRIBUTES ? GetLastError() : 0;
    DRIVE_LOG_A("GetFileAttributesA", n ? n : "(null)", mapped ? m : "(unmapped)",
                (void*)(uintptr_t)r, err);
    file_trace("GetFileAttributesA", n, mapped ? m : NULL, (uint64_t)r, err);
    return r;
}

static DWORD WINAPI hk_GetFileAttributesW(LPCWSTR n)
{
    wchar_t m[MAX_PATH * 2];
    char u8[MAX_PATH * 4], mu8[MAX_PATH * 4];
    int mapped = n && gl_drive_map_path_w(n, m, MAX_PATH * 2);
    DWORD r = GetFileAttributesW(mapped ? m : n);
    uint32_t err = r == INVALID_FILE_ATTRIBUTES ? GetLastError() : 0;
    wide_to_utf8(n, u8, sizeof u8);
    if (mapped) wide_to_utf8(m, mu8, sizeof mu8);
    DRIVE_LOG_A("GetFileAttributesW", u8, mapped ? mu8 : "(unmapped)",
                (void*)(uintptr_t)r, err);
    file_trace("GetFileAttributesW", u8, mapped ? mu8 : NULL, (uint64_t)r, err);
    return r;
}

static BOOL WINAPI hk_GetFileAttributesExA(LPCSTR n, GET_FILEEX_INFO_LEVELS l, LPVOID info)
{
    char m[MAX_PATH * 2];
    int mapped = n && gl_drive_map_path(n, m, sizeof m);
    BOOL r = GetFileAttributesExA(mapped ? m : n, l, info);
    uint32_t err = r ? 0 : GetLastError();
    DRIVE_LOG_A("GetFileAttributesExA", n ? n : "(null)",
                mapped ? m : "(unmapped)", (void*)(uintptr_t)r, err);
    file_trace("GetFileAttributesExA", n, mapped ? m : NULL, (uint64_t)r, err);
    return r;
}

static BOOL WINAPI hk_GetFileAttributesExW(LPCWSTR n, GET_FILEEX_INFO_LEVELS l, LPVOID info)
{
    wchar_t m[MAX_PATH * 2];
    char u8[MAX_PATH * 4], mu8[MAX_PATH * 4];
    int mapped = n && gl_drive_map_path_w(n, m, MAX_PATH * 2);
    BOOL r = GetFileAttributesExW(mapped ? m : n, l, info);
    uint32_t err = r ? 0 : GetLastError();
    wide_to_utf8(n, u8, sizeof u8);
    if (mapped) wide_to_utf8(m, mu8, sizeof mu8);
    DRIVE_LOG_A("GetFileAttributesExW", u8, mapped ? mu8 : "(unmapped)",
                (void*)(uintptr_t)r, err);
    file_trace("GetFileAttributesExW", u8, mapped ? mu8 : NULL, (uint64_t)r, err);
    return r;
}

static HANDLE WINAPI hk_FindFirstFileA(LPCSTR n, LPWIN32_FIND_DATAA data)
{
    char m[MAX_PATH * 2];
    int mapped = n && gl_drive_map_path(n, m, sizeof m);
    HANDLE h = FindFirstFileA(mapped ? m : n, data);
    uint32_t err = h == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    DRIVE_LOG_A("FindFirstFileA", n ? n : "(null)", mapped ? m : "(unmapped)", h, err);
    file_trace("FindFirstFileA", n, mapped ? m : NULL, (uint64_t)(uintptr_t)h, err);
    return h;
}

static HANDLE WINAPI hk_FindFirstFileW(LPCWSTR n, LPWIN32_FIND_DATAW data)
{
    wchar_t m[MAX_PATH * 2];
    char u8[MAX_PATH * 4], mu8[MAX_PATH * 4];
    int mapped = n && gl_drive_map_path_w(n, m, MAX_PATH * 2);
    HANDLE h = FindFirstFileW(mapped ? m : n, data);
    uint32_t err = h == INVALID_HANDLE_VALUE ? GetLastError() : 0;
    wide_to_utf8(n, u8, sizeof u8);
    if (mapped) wide_to_utf8(m, mu8, sizeof mu8);
    DRIVE_LOG_A("FindFirstFileW", u8, mapped ? mu8 : "(unmapped)", h, err);
    file_trace("FindFirstFileW", u8, mapped ? mu8 : NULL, (uint64_t)(uintptr_t)h, err);
    return h;
}

static HANDLE WINAPI hk_FindFirstFileExA(LPCSTR n, FINDEX_INFO_LEVELS level,
                                         LPVOID data, FINDEX_SEARCH_OPS op,
                                         LPVOID filter, DWORD flags)
{
    char m[MAX_PATH * 2];
    if (n && gl_drive_map_path(n, m, sizeof m)) {
        HANDLE h = FindFirstFileExA(m, level, data, op, filter, flags);
        DRIVE_LOG_A("FindFirstFileExA", n, m, h,
                    h == INVALID_HANDLE_VALUE ? GetLastError() : 0);
        return h;
    }
    return FindFirstFileExA(n, level, data, op, filter, flags);
}

static HANDLE WINAPI hk_FindFirstFileExW(LPCWSTR n, FINDEX_INFO_LEVELS level,
                                         LPVOID data, FINDEX_SEARCH_OPS op,
                                         LPVOID filter, DWORD flags)
{
    wchar_t m[MAX_PATH * 2];
    if (n && gl_drive_map_path_w(n, m, MAX_PATH * 2)) {
        HANDLE h = FindFirstFileExW(m, level, data, op, filter, flags);
        DRIVE_LOG_A("FindFirstFileExW", "(wide)", "(wide)", h,
                    h == INVALID_HANDLE_VALUE ? GetLastError() : 0);
        return h;
    }
    return FindFirstFileExW(n, level, data, op, filter, flags);
}

static BOOL WINAPI hk_CreateDirectoryA(LPCSTR n, LPSECURITY_ATTRIBUTES sa)
{
    char m[MAX_PATH * 2];
    if (n && gl_drive_map_path(n, m, sizeof m)) {
        BOOL r = CreateDirectoryA(m, sa);
        DRIVE_LOG_A("CreateDirectoryA", n, m, (void*)(uintptr_t)r, r ? 0 : GetLastError());
        return r;
    }
    return CreateDirectoryA(n, sa);
}

static BOOL WINAPI hk_CreateDirectoryW(LPCWSTR n, LPSECURITY_ATTRIBUTES sa)
{
    wchar_t m[MAX_PATH * 2];
    char u8[MAX_PATH * 4], mu8[MAX_PATH * 4];
    int mapped = n && gl_drive_map_path_w(n, m, MAX_PATH * 2);
    BOOL r = CreateDirectoryW(mapped ? m : n, sa);
    uint32_t err = r ? 0 : GetLastError();
    wide_to_utf8(n, u8, sizeof u8);
    if (mapped) wide_to_utf8(m, mu8, sizeof mu8);
    DRIVE_LOG_A("CreateDirectoryW", u8, mapped ? mu8 : "(unmapped)",
                (void*)(uintptr_t)r, err);
    file_trace("CreateDirectoryW", u8, mapped ? mu8 : NULL, (uint64_t)r, err);
    return r;
}

static BOOL WINAPI hk_RemoveDirectoryA(LPCSTR n)
{
    char m[MAX_PATH * 2];
    if (n && gl_drive_map_path(n, m, sizeof m)) {
        BOOL r = RemoveDirectoryA(m);
        DRIVE_LOG_A("RemoveDirectoryA", n, m, (void*)(uintptr_t)r, r ? 0 : GetLastError());
        return r;
    }
    return RemoveDirectoryA(n);
}

static BOOL WINAPI hk_RemoveDirectoryW(LPCWSTR n)
{
    wchar_t m[MAX_PATH * 2];
    if (n && gl_drive_map_path_w(n, m, MAX_PATH * 2)) {
        BOOL r = RemoveDirectoryW(m);
        DRIVE_LOG_A("RemoveDirectoryW", "(wide)", "(wide)", (void*)(uintptr_t)r,
                    r ? 0 : GetLastError());
        return r;
    }
    return RemoveDirectoryW(n);
}

static BOOL WINAPI hk_DeleteFileA(LPCSTR n)
{
    char m[MAX_PATH * 2];
    if (n && gl_drive_map_path(n, m, sizeof m)) {
        BOOL r = DeleteFileA(m);
        DRIVE_LOG_A("DeleteFileA", n, m, (void*)(uintptr_t)r, r ? 0 : GetLastError());
        return r;
    }
    return DeleteFileA(n);
}

static BOOL WINAPI hk_DeleteFileW(LPCWSTR n)
{
    wchar_t m[MAX_PATH * 2];
    if (n && gl_drive_map_path_w(n, m, MAX_PATH * 2)) {
        BOOL r = DeleteFileW(m);
        DRIVE_LOG_A("DeleteFileW", "(wide)", "(wide)", (void*)(uintptr_t)r,
                    r ? 0 : GetLastError());
        return r;
    }
    return DeleteFileW(n);
}

static BOOL WINAPI hk_MoveFileA(LPCSTR from, LPCSTR to)
{
    char mf[MAX_PATH * 2], mt[MAX_PATH * 2];
    int f = from && gl_drive_map_path(from, mf, sizeof mf);
    int t = to && gl_drive_map_path(to, mt, sizeof mt);
    if (f || t) {
        BOOL r = MoveFileA(f ? mf : from, t ? mt : to);
        DRIVE_LOG_A("MoveFileA", from ? from : "", f ? mf : (to ? to : ""),
                    (void*)(uintptr_t)r, r ? 0 : GetLastError());
        return r;
    }
    return MoveFileA(from, to);
}

static BOOL WINAPI hk_MoveFileW(LPCWSTR from, LPCWSTR to)
{
    wchar_t mf[MAX_PATH * 2], mt[MAX_PATH * 2];
    int f = from && gl_drive_map_path_w(from, mf, MAX_PATH * 2);
    int t = to && gl_drive_map_path_w(to, mt, MAX_PATH * 2);
    if (f || t) {
        BOOL r = MoveFileW(f ? mf : from, t ? mt : to);
        DRIVE_LOG_A("MoveFileW", "(wide)", "(wide)", (void*)(uintptr_t)r,
                    r ? 0 : GetLastError());
        return r;
    }
    return MoveFileW(from, to);
}

static BOOL WINAPI hk_MoveFileExA(LPCSTR from, LPCSTR to, DWORD flags)
{
    char mf[MAX_PATH * 2], mt[MAX_PATH * 2];
    int f = from && gl_drive_map_path(from, mf, sizeof mf);
    int t = to && gl_drive_map_path(to, mt, sizeof mt);
    if (f || t) {
        BOOL r = MoveFileExA(f ? mf : from, t ? mt : to, flags);
        DRIVE_LOG_A("MoveFileExA", from ? from : "", f ? mf : (to ? to : ""),
                    (void*)(uintptr_t)r, r ? 0 : GetLastError());
        return r;
    }
    return MoveFileExA(from, to, flags);
}

static BOOL WINAPI hk_MoveFileExW(LPCWSTR from, LPCWSTR to, DWORD flags)
{
    wchar_t mf[MAX_PATH * 2], mt[MAX_PATH * 2];
    int f = from && gl_drive_map_path_w(from, mf, MAX_PATH * 2);
    int t = to && gl_drive_map_path_w(to, mt, MAX_PATH * 2);
    if (f || t) {
        BOOL r = MoveFileExW(f ? mf : from, t ? mt : to, flags);
        DRIVE_LOG_A("MoveFileExW", "(wide)", "(wide)", (void*)(uintptr_t)r,
                    r ? 0 : GetLastError());
        return r;
    }
    return MoveFileExW(from, to, flags);
}

static BOOL WINAPI hk_CopyFileA(LPCSTR from, LPCSTR to, BOOL fail_if_exists)
{
    char mf[MAX_PATH * 2], mt[MAX_PATH * 2];
    int f = from && gl_drive_map_path(from, mf, sizeof mf);
    int t = to && gl_drive_map_path(to, mt, sizeof mt);
    if (f || t) {
        BOOL r = CopyFileA(f ? mf : from, t ? mt : to, fail_if_exists);
        DRIVE_LOG_A("CopyFileA", from ? from : "", f ? mf : (to ? to : ""),
                    (void*)(uintptr_t)r, r ? 0 : GetLastError());
        return r;
    }
    return CopyFileA(from, to, fail_if_exists);
}

static BOOL WINAPI hk_CopyFileW(LPCWSTR from, LPCWSTR to, BOOL fail_if_exists)
{
    wchar_t mf[MAX_PATH * 2], mt[MAX_PATH * 2];
    int f = from && gl_drive_map_path_w(from, mf, MAX_PATH * 2);
    int t = to && gl_drive_map_path_w(to, mt, MAX_PATH * 2);
    if (f || t) {
        BOOL r = CopyFileW(f ? mf : from, t ? mt : to, fail_if_exists);
        DRIVE_LOG_A("CopyFileW", "(wide)", "(wide)", (void*)(uintptr_t)r,
                    r ? 0 : GetLastError());
        return r;
    }
    return CopyFileW(from, to, fail_if_exists);
}

static BOOL WINAPI hk_GetDiskFreeSpaceExW(LPCWSTR dir, PULARGE_INTEGER free_avail,
                                          PULARGE_INTEGER total,
                                          PULARGE_INTEGER total_free)
{
    wchar_t m[MAX_PATH * 2];
    if (dir && gl_drive_map_path_w(dir, m, MAX_PATH * 2)) {
        BOOL r = GetDiskFreeSpaceExW(m, free_avail, total, total_free);
        DRIVE_LOG_A("GetDiskFreeSpaceExW", "(wide)", "(wide)",
                    (void*)(uintptr_t)r, r ? 0 : GetLastError());
        return r;
    }
    return GetDiskFreeSpaceExW(dir, free_avail, total, total_free);
}

static UINT WINAPI hk_GetDriveTypeW(LPCWSTR root)
{
    wchar_t m[MAX_PATH * 2];
    if (root && gl_drive_map_path_w(root, m, MAX_PATH * 2)) {
        UINT t = GetDriveTypeW(m);
        DRIVE_LOG_A("GetDriveTypeW", "(wide)", "(wide)", (void*)(uintptr_t)t, 0);
        return t;
    }
    return GetDriveTypeW(root);
}

static BOOL WINAPI hk_GetVolumeInformationW(LPCWSTR root, LPWSTR name, DWORD name_len,
                                            LPDWORD serial, LPDWORD max_len,
                                            LPDWORD flags, LPWSTR fs_name,
                                            DWORD fs_len)
{
    wchar_t m[MAX_PATH * 2];
    if (root && gl_drive_map_path_w(root, m, MAX_PATH * 2)) {
        BOOL r = GetVolumeInformationW(m, name, name_len, serial, max_len, flags,
                                       fs_name, fs_len);
        DRIVE_LOG_A("GetVolumeInformationW", "(wide)", "(wide)",
                    (void*)(uintptr_t)r, r ? 0 : GetLastError());
        return r;
    }
    return GetVolumeInformationW(root, name, name_len, serial, max_len, flags,
                                 fs_name, fs_len);
}

static DWORD WINAPI hk_GetFullPathNameA(LPCSTR n, DWORD len, LPSTR buf, LPSTR* part)
{
    char m[MAX_PATH * 2];
    if (n && gl_drive_map_path(n, m, sizeof m)) {
        DWORD r = GetFullPathNameA(m, len, buf, part);
        DRIVE_LOG_A("GetFullPathNameA", n, m, (void*)(uintptr_t)r,
                    r ? 0 : GetLastError());
        return r;
    }
    return GetFullPathNameA(n, len, buf, part);
}

static DWORD WINAPI hk_GetFullPathNameW(LPCWSTR n, DWORD len, LPWSTR buf, LPWSTR* part)
{
    wchar_t m[MAX_PATH * 2];
    if (n && gl_drive_map_path_w(n, m, MAX_PATH * 2)) {
        DWORD r = GetFullPathNameW(m, len, buf, part);
        DRIVE_LOG_A("GetFullPathNameW", "(wide)", "(wide)", (void*)(uintptr_t)r,
                    r ? 0 : GetLastError());
        return r;
    }
    return GetFullPathNameW(n, len, buf, part);
}

/* ---------------------------------------------------------------- */
/* outbound telemetry: WinHTTP fails closed                         */
/* ---------------------------------------------------------------- */
/* The title's Breakpad reporter uploads minidumps to backtrace.io over
 * WinHTTP.  Every outbound WinHTTP entry point fails with
 * ERROR_WINHTTP_CANNOT_CONNECT before a socket is opened, so a crash can
 * never ship telemetry off the machine. */
#define GL_WINHTTP_CANNOT_CONNECT 12029u

static void* WINAPI hk_WinHttpConnect(void* session, const wchar_t* server,
                                      unsigned short port, DWORD reserved)
{
    void* ret = __builtin_return_address(0);
    (void)session; (void)server; (void)port; (void)reserved;
    gl_dyn_log("WinHttpConnect", "winhttp.dll", "", "blocked",
               "outbound telemetry refused (ERROR_WINHTTP_CANNOT_CONNECT)",
               0, GL_WINHTTP_CANNOT_CONNECT, caller_rva(ret));
    gl_trace_eventf("loader.telemetry_blocked", "api=WinHttpConnect caller=0x%X",
                    caller_rva(ret));
    SetLastError(GL_WINHTTP_CANNOT_CONNECT);
    return NULL;
}

static void* WINAPI hk_WinHttpOpenRequest(void* connect, const wchar_t* verb,
                                          const wchar_t* object, const wchar_t* version,
                                          const wchar_t* referrer,
                                          const wchar_t* const* accept_types,
                                          DWORD flags)
{
    void* ret = __builtin_return_address(0);
    (void)connect; (void)verb; (void)object; (void)version; (void)referrer;
    (void)accept_types; (void)flags;
    gl_dyn_log("WinHttpOpenRequest", "winhttp.dll", "", "blocked",
               "outbound telemetry refused (ERROR_WINHTTP_CANNOT_CONNECT)",
               0, GL_WINHTTP_CANNOT_CONNECT, caller_rva(ret));
    gl_trace_eventf("loader.telemetry_blocked", "api=WinHttpOpenRequest caller=0x%X",
                    caller_rva(ret));
    SetLastError(GL_WINHTTP_CANNOT_CONNECT);
    return NULL;
}

static BOOL WINAPI hk_WinHttpSendRequest(void* request, const wchar_t* headers,
                                         DWORD headers_len, void* optional,
                                         DWORD optional_len, DWORD_PTR total_len,
                                         DWORD_PTR context)
{
    void* ret = __builtin_return_address(0);
    (void)request; (void)headers; (void)headers_len; (void)optional;
    (void)optional_len; (void)total_len; (void)context;
    gl_dyn_log("WinHttpSendRequest", "winhttp.dll", "", "blocked",
               "outbound telemetry refused (ERROR_WINHTTP_CANNOT_CONNECT)",
               0, GL_WINHTTP_CANNOT_CONNECT, caller_rva(ret));
    gl_trace_eventf("loader.telemetry_blocked", "api=WinHttpSendRequest caller=0x%X",
                    caller_rva(ret));
    SetLastError(GL_WINHTTP_CANNOT_CONNECT);
    return FALSE;
}

static BOOL WINAPI hk_WinHttpWriteData(void* request, const void* buffer,
                                       DWORD bytes, DWORD* written)
{
    void* ret = __builtin_return_address(0);
    (void)request; (void)buffer; (void)bytes;
    if (written) *written = 0;
    gl_dyn_log("WinHttpWriteData", "winhttp.dll", "", "blocked",
               "outbound telemetry refused (ERROR_WINHTTP_CANNOT_CONNECT)",
               0, GL_WINHTTP_CANNOT_CONNECT, caller_rva(ret));
    gl_trace_eventf("loader.telemetry_blocked", "api=WinHttpWriteData caller=0x%X",
                    caller_rva(ret));
    SetLastError(GL_WINHTTP_CANNOT_CONNECT);
    return FALSE;
}

static BOOL WINAPI hk_WinHttpReceiveResponse(void* request, void* reserved)
{
    void* ret = __builtin_return_address(0);
    (void)request; (void)reserved;
    gl_dyn_log("WinHttpReceiveResponse", "winhttp.dll", "", "blocked",
               "outbound telemetry refused (ERROR_WINHTTP_CANNOT_CONNECT)",
               0, GL_WINHTTP_CANNOT_CONNECT, caller_rva(ret));
    gl_trace_eventf("loader.telemetry_blocked", "api=WinHttpReceiveResponse caller=0x%X",
                    caller_rva(ret));
    SetLastError(GL_WINHTTP_CANNOT_CONNECT);
    return FALSE;
}

/* ---------------------------------------------------------------- */
/* guest worker threads: 16 MiB stack reservation                   */
/* ---------------------------------------------------------------- */
/* In-thread shader compilation needs far more stack than the 1 MiB CRT
 * default; a title worker thread that overflows is a silent 0xC00000FD in
 * the middle of PSO creation.  Every guest CreateThread reserves at least
 * 16 MiB (the loader's own threads never pass through this hook). */
#define GL_TITLE_THREAD_STACK (16u * 1024u * 1024u)

static HANDLE WINAPI hk_CreateThread(LPSECURITY_ATTRIBUTES attrs, SIZE_T stack_size,
                                     LPTHREAD_START_ROUTINE start, LPVOID arg,
                                     DWORD flags, LPDWORD thread_id)
{
    void* ret = __builtin_return_address(0);
    HANDLE h;
    if (stack_size < GL_TITLE_THREAD_STACK) stack_size = GL_TITLE_THREAD_STACK;
    h = CreateThread(attrs, stack_size, start, arg, flags, thread_id);
    gl_dyn_log("CreateThread", "(kernel32)", "", "stack_raised",
               "16 MiB reservation", (uint64_t)(uintptr_t)h,
               h ? 0 : GetLastError(), caller_rva(ret));
    return h;
}

/* ---------------------------------------------------------------- */
/* Bink frame-buffer interposition (diagnostic)                     */
/* ---------------------------------------------------------------- */
/* BINKFRAMEBUFFERS (proven from Bink2Scarlett.dll BinkGetFrameBuffersInfo @ 0x3140
 * and title.exe @ 0x442f760):
 *   +0x00..+0x17: 6 x 32-bit header (TotalFrames, YA w/h, cRcB w/h, FrameNum)
 *   +0x18..+0x107: Frames[3], each 80 bytes (0x50) = 5 BINKPLANEs (Y, cR, cB, A, H),
 *                  each 16 bytes: { void* Buffer (+0x00); S32 Allocate (+0x08); U32 BufferPitch (+0x0C) }. */
typedef int (__cdecl* fn_bink_fb)(void* bink, void* fb);
static fn_bink_fb g_bink_get_info, g_bink_register;
static void bink_log_fb(const char* what, void* bink, const void* fb, int rc)
{
    const uint32_t* h = (const uint32_t*)fb;
    int f, pl;
    if (!fb) { gl_trace_eventf("bink.fb", "%s bink=%p fb=NULL rc=%d", what, bink, rc); return; }
    gl_trace_eventf("bink.fb", "%s bink=%p rc=%d frames=%d YA=%ux%u cRcB=%ux%u framenum=%u",
                    what, bink, rc, (int)h[0], h[1], h[2], h[3], h[4], h[5]);
    for (f = 0; f < 3 && f < (int)h[0]; f++) {
        char line[400];
        int n = 0;
        for (pl = 0; pl < 5; pl++) {
            const unsigned char* p = (const unsigned char*)fb + 0x18 + (size_t)f * 80 + (size_t)pl * 16;
            uint64_t buf = *(const uint64_t*)(p + 0);
            int32_t alloc = *(const int32_t*)(p + 8);
            uint32_t pitch = *(const uint32_t*)(p + 12);
            n += snprintf(line + n, sizeof line - (size_t)n, " %c{buf=0x%llx alloc=%d pitch=%u}",
                          "YRBAH"[pl], (unsigned long long)buf, alloc, pitch);
        }
        gl_trace_eventf("bink.fb", "%s frame%d:%s", what, f, line);
    }
}
static int __cdecl hk_BinkGetFrameBuffersInfo(void* bink, void* fb)
{
    int rc = g_bink_get_info ? g_bink_get_info(bink, fb) : 0;
    bink_log_fb("GetFrameBuffersInfo", bink, fb, rc);
    return rc;
}
static int __cdecl hk_BinkRegisterFrameBuffers(void* bink, void* fb)
{
    int rc;
    bink_log_fb("RegisterFrameBuffers(before)", bink, fb, 0);
    if (fb) {
        /* Safety net using the verified binary layout (+0x18, 5 x 16B planes:
         * { void* Buffer @ +0; S32 Allocate @ +8; U32 BufferPitch @ +12 }).
         * With the UMA res_map fallback in devicex_proxy, target title itself should
         * already populate every Allocate=1 plane; this only triggers if any
         * plane still arrives NULL. */
        uint32_t* h = (uint32_t*)fb;
        uint32_t frames = h[0] > 3u ? 3u : h[0];
        uint32_t f, p, filled = 0;
        for (f = 0; f < frames; f++) {
            for (p = 0; p < 5u; p++) {
                unsigned char* pl = (unsigned char*)fb + 0x18 + (size_t)f * 80 + (size_t)p * 16;
                void** buf = (void**)(pl + 0);
                int32_t alloc = *(int32_t*)(pl + 8);
                uint32_t w = (p == 1u || p == 2u) ? h[3] : h[1];
                uint32_t ht = (p == 1u || p == 2u) ? h[4] : h[2];
                if (alloc == 1 && *buf == NULL && w && ht && w <= 16384u && ht <= 16384u) {
                    uint32_t pitch = (w + 255u) & ~255u;
                    void* mem = VirtualAlloc(NULL, (SIZE_T)pitch * ht, MEM_COMMIT | MEM_RESERVE,
                                             PAGE_READWRITE);
                    if (mem) {
                        *buf = mem;
                        *(uint32_t*)(pl + 12) = pitch;
                        filled++;
                    }
                }
            }
        }
        if (filled)
            gl_trace_eventf("bink.fb", "RegisterFrameBuffers: %u NULL Allocate=1 plane(s) given host memory",
                            filled);
    }
    rc = g_bink_register ? g_bink_register(bink, fb) : 0;
    return rc;
}
/* BinkSetMemory(alloc, free): Bink allocates the planes the title registers
 * with Allocate=1 through the title's callback; log each request and never
 * let Bink see NULL (fallback: host memory, flagged in the trace). */
typedef void* (__cdecl* fn_bink_alloc)(uint64_t bytes);
typedef void (__cdecl* fn_bink_free)(void* p);
typedef void (__cdecl* fn_bink_set_memory)(fn_bink_alloc a, fn_bink_free f);
static fn_bink_set_memory g_bink_set_memory;
static fn_bink_alloc g_bink_title_alloc;
static fn_bink_free g_bink_title_free;
static volatile LONG g_bink_alloc_log;
#define BINK_FALLBACK_CAP 256
static void* g_bink_fallback[BINK_FALLBACK_CAP];
static SRWLOCK g_bink_fb_lock = SRWLOCK_INIT;
static void* __cdecl hk_bink_alloc(uint64_t bytes)
{
    void* p = g_bink_title_alloc ? g_bink_title_alloc(bytes) : NULL;
    int fell_back = 0;
    if (p == (void*)(intptr_t)-1) {
        gl_trace_eventf("bink.alloc", "bytes=0x%llx -> -1 from the title allocator (failure sentinel)",
                        (unsigned long long)bytes);
        p = NULL;
    }
    if (!p) {
        p = VirtualAlloc(NULL, (SIZE_T)bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if (p) {
            int i;
            fell_back = 1;
            AcquireSRWLockExclusive(&g_bink_fb_lock);
            for (i = 0; i < BINK_FALLBACK_CAP; i++) if (!g_bink_fallback[i]) { g_bink_fallback[i] = p; break; }
            ReleaseSRWLockExclusive(&g_bink_fb_lock);
        }
    }
    if (InterlockedIncrement(&g_bink_alloc_log) <= 64 || fell_back)
        gl_trace_eventf("bink.alloc", "bytes=0x%llx -> %p%s", (unsigned long long)bytes, p,
                        fell_back ? " (title allocator returned NULL; host fallback)" : "");
    return p;
}
static void __cdecl hk_bink_free(void* p)
{
    int i, mine = 0;
    if (!p) return;
    AcquireSRWLockExclusive(&g_bink_fb_lock);
    for (i = 0; i < BINK_FALLBACK_CAP; i++) if (g_bink_fallback[i] == p) { g_bink_fallback[i] = NULL; mine = 1; break; }
    ReleaseSRWLockExclusive(&g_bink_fb_lock);
    if (mine) { VirtualFree(p, 0, MEM_RELEASE); return; }
    if (g_bink_title_free) g_bink_title_free(p);
}
static void __cdecl hk_BinkSetMemory(fn_bink_alloc a, fn_bink_free f)
{
    g_bink_title_alloc = a;
    g_bink_title_free = f;
    gl_trace_eventf("bink.setmemory", "title alloc=%p free=%p (wrapped)", (void*)a, (void*)f);
    if (g_bink_set_memory) g_bink_set_memory(a ? hk_bink_alloc : NULL, f ? hk_bink_free : NULL);
}

/* Generic pass-through tracing for the Bink playback path.  Every traced
 * export takes at most four integer/pointer arguments (x64: rcx/rdx/r8/r9),
 * so one forwarding shape fits all.  For exports whose first argument is an
 * HBINK, the header counters are logged too:
 *   +0 Width +4 Height +8 Frames +12 FrameNum +16 LastFrameNum
 *   +20 FrameRate +24 FrameRateDiv +28 ReadError +32 OpenFlags ... */
typedef uint64_t (__cdecl* fn_bink4)(uint64_t, uint64_t, uint64_t, uint64_t);
enum { BT_OPEN, BT_START_ASYNC, BT_DOFRAME, BT_ASYNC_MULTI, BT_ASYNC_WAIT, BT_NEXT, BT_WAIT,
       BT_SKIP, BT_GOTO, BT_PAUSE, BT_CLOSE, BT_SNDSYS, BT_FILECB, BT_STOP_REQ, BT_STOP_WAIT,
       BT_PLATFORM, BT_COUNT };
static const struct { const char* name; int hbink_arg0; } g_bt_info[BT_COUNT] = {
    { "BinkOpenWithOptions", 0 }, { "BinkStartAsyncThread", 0 }, { "BinkDoFrame", 1 },
    { "BinkDoFrameAsyncMulti", 1 }, { "BinkDoFrameAsyncWait", 1 }, { "BinkNextFrame", 1 },
    { "BinkWait", 1 }, { "BinkShouldSkip", 1 }, { "BinkGoto", 1 }, { "BinkPause", 1 },
    { "BinkClose", 1 }, { "BinkSetSoundSystem", 0 }, { "BinkSetOSFileCallbacks", 0 },
    { "BinkRequestStopAsyncThreadsMulti", 0 }, { "BinkWaitStopAsyncThreadsMulti", 0 },
    { "BinkGetPlatformInfo", 0 },
};
static fn_bink4 g_bt_real[BT_COUNT];
static volatile LONG g_bt_calls[BT_COUNT];

static uint64_t bink_trace_call(int id, uint64_t a, uint64_t b, uint64_t c, uint64_t d)
{
    LONG n = InterlockedIncrement(&g_bt_calls[id]);
    uint64_t rv = g_bt_real[id] ? g_bt_real[id](a, b, c, d) : 0;
    /* first 24 calls of each, then powers of two (BinkWait/AsyncWait poll a lot) */
    if (n <= 24 || (n & (n - 1)) == 0) {
        const uint32_t* h = NULL;
        if (id == BT_OPEN && rv) h = (const uint32_t*)(uintptr_t)rv;
        else if (g_bt_info[id].hbink_arg0 && a && id != BT_CLOSE) h = (const uint32_t*)(uintptr_t)a;
        if (h) {
            gl_trace_eventf("bink.call", "%s #%ld tid=%lu a=0x%llX b=0x%llX c=0x%llX d=0x%llX -> 0x%llX "
                            "| %ux%u frames=%u framenum=%u last=%u rate=%u/%u readerr=%u flags=0x%X",
                            g_bt_info[id].name, (long)n, (unsigned long)GetCurrentThreadId(),
                            (unsigned long long)a, (unsigned long long)b, (unsigned long long)c,
                            (unsigned long long)d, (unsigned long long)rv,
                            h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], h[8]);
        } else {
            gl_trace_eventf("bink.call", "%s #%ld tid=%lu a=0x%llX b=0x%llX c=0x%llX d=0x%llX -> 0x%llX",
                            g_bt_info[id].name, (long)n, (unsigned long)GetCurrentThreadId(),
                            (unsigned long long)a, (unsigned long long)b, (unsigned long long)c,
                            (unsigned long long)d, (unsigned long long)rv);
        }
    }
    return rv;
}
#define BINK_TRACE_THUNK(ID) \
    static uint64_t __cdecl hk_bt_##ID(uint64_t a, uint64_t b, uint64_t c, uint64_t d) \
    { return bink_trace_call(ID, a, b, c, d); }
BINK_TRACE_THUNK(BT_OPEN) BINK_TRACE_THUNK(BT_START_ASYNC) BINK_TRACE_THUNK(BT_DOFRAME)
BINK_TRACE_THUNK(BT_ASYNC_MULTI) BINK_TRACE_THUNK(BT_ASYNC_WAIT) BINK_TRACE_THUNK(BT_NEXT)
BINK_TRACE_THUNK(BT_WAIT) BINK_TRACE_THUNK(BT_SKIP) BINK_TRACE_THUNK(BT_GOTO)
BINK_TRACE_THUNK(BT_PAUSE) BINK_TRACE_THUNK(BT_CLOSE) BINK_TRACE_THUNK(BT_SNDSYS)
BINK_TRACE_THUNK(BT_FILECB) BINK_TRACE_THUNK(BT_STOP_REQ) BINK_TRACE_THUNK(BT_STOP_WAIT)
BINK_TRACE_THUNK(BT_PLATFORM)
static void* const g_bt_thunks[BT_COUNT] = {
    (void*)hk_bt_BT_OPEN, (void*)hk_bt_BT_START_ASYNC, (void*)hk_bt_BT_DOFRAME,
    (void*)hk_bt_BT_ASYNC_MULTI, (void*)hk_bt_BT_ASYNC_WAIT, (void*)hk_bt_BT_NEXT,
    (void*)hk_bt_BT_WAIT, (void*)hk_bt_BT_SKIP, (void*)hk_bt_BT_GOTO, (void*)hk_bt_BT_PAUSE,
    (void*)hk_bt_BT_CLOSE, (void*)hk_bt_BT_SNDSYS, (void*)hk_bt_BT_FILECB,
    (void*)hk_bt_BT_STOP_REQ, (void*)hk_bt_BT_STOP_WAIT, (void*)hk_bt_BT_PLATFORM,
};

void* gl_bink_wrap(const char* symbol, void* real)
{
    int i;
    if (!symbol || !real) return NULL;
    if (!getenv("GL_NO_BINK_TRACE")) {
        for (i = 0; i < BT_COUNT; i++) {
            if (strcmp(symbol, g_bt_info[i].name) == 0) {
                g_bt_real[i] = (fn_bink4)real;
                return g_bt_thunks[i];
            }
        }
    }
    if (strcmp(symbol, "BinkSetMemory") == 0) {
        g_bink_set_memory = (fn_bink_set_memory)real; return (void*)hk_BinkSetMemory;
    }
    if (strcmp(symbol, "BinkGetFrameBuffersInfo") == 0) {
        g_bink_get_info = (fn_bink_fb)real; return (void*)hk_BinkGetFrameBuffersInfo;
    }
    if (strcmp(symbol, "BinkRegisterFrameBuffers") == 0) {
        g_bink_register = (fn_bink_fb)real; return (void*)hk_BinkRegisterFrameBuffers;
    }
    return NULL;
}

/* ---------------------------------------------------------------- */
int gl_loader_hook_for(const char* symbol, void** target)
{
    static const struct { const char* name; void* fn; } hooks[] = {
        { "LoadLibraryA", (void*)hk_LoadLibraryA },
        { "LoadLibraryW", (void*)hk_LoadLibraryW },
        { "LoadLibraryExA", (void*)hk_LoadLibraryExA },
        { "LoadLibraryExW", (void*)hk_LoadLibraryExW },
        { "GetModuleHandleA", (void*)hk_GetModuleHandleA },
        { "GetModuleHandleW", (void*)hk_GetModuleHandleW },
        { "GetModuleHandleExA", (void*)hk_GetModuleHandleExA },
        { "GetModuleHandleExW", (void*)hk_GetModuleHandleExW },
        { "GetProcAddress", (void*)hk_GetProcAddress },
        { "GetModuleFileNameA", (void*)hk_GetModuleFileNameA },
        { "GetModuleFileNameW", (void*)hk_GetModuleFileNameW },
        { "RtlPcToFileHeader", (void*)hk_RtlPcToFileHeader },
        { "FreeLibrary", (void*)hk_FreeLibrary },
        { "GetCommandLineA", (void*)hk_GetCommandLineA },
        { "GetCommandLineW", (void*)hk_GetCommandLineW },
        { "CreateThread", (void*)hk_CreateThread },
        { "WinHttpConnect", (void*)hk_WinHttpConnect },
        { "WinHttpOpenRequest", (void*)hk_WinHttpOpenRequest },
        { "WinHttpSendRequest", (void*)hk_WinHttpSendRequest },
        { "WinHttpWriteData", (void*)hk_WinHttpWriteData },
        { "WinHttpReceiveResponse", (void*)hk_WinHttpReceiveResponse },
    };
    /* File APIs are only intercepted when --map-drive is configured; the
     * default run keeps direct host-native bindings for them. */
    static const struct { const char* name; void* fn; } file_hooks[] = {
        { "CreateFileA", (void*)hk_CreateFileA },
        { "CreateFileW", (void*)hk_CreateFileW },
        { "CreateFile2", (void*)hk_CreateFile2 },
        { "GetFileAttributesA", (void*)hk_GetFileAttributesA },
        { "GetFileAttributesW", (void*)hk_GetFileAttributesW },
        { "GetFileAttributesExA", (void*)hk_GetFileAttributesExA },
        { "GetFileAttributesExW", (void*)hk_GetFileAttributesExW },
        { "FindFirstFileA", (void*)hk_FindFirstFileA },
        { "FindFirstFileW", (void*)hk_FindFirstFileW },
        { "FindFirstFileExA", (void*)hk_FindFirstFileExA },
        { "FindFirstFileExW", (void*)hk_FindFirstFileExW },
        { "CreateDirectoryA", (void*)hk_CreateDirectoryA },
        { "CreateDirectoryW", (void*)hk_CreateDirectoryW },
        { "RemoveDirectoryA", (void*)hk_RemoveDirectoryA },
        { "RemoveDirectoryW", (void*)hk_RemoveDirectoryW },
        { "DeleteFileA", (void*)hk_DeleteFileA },
        { "DeleteFileW", (void*)hk_DeleteFileW },
        { "MoveFileA", (void*)hk_MoveFileA },
        { "MoveFileW", (void*)hk_MoveFileW },
        { "MoveFileExA", (void*)hk_MoveFileExA },
        { "MoveFileExW", (void*)hk_MoveFileExW },
        { "CopyFileA", (void*)hk_CopyFileA },
        { "CopyFileW", (void*)hk_CopyFileW },
        { "GetFullPathNameA", (void*)hk_GetFullPathNameA },
        { "GetFullPathNameW", (void*)hk_GetFullPathNameW },
        { "GetDiskFreeSpaceExW", (void*)hk_GetDiskFreeSpaceExW },
        { "GetDriveTypeW", (void*)hk_GetDriveTypeW },
        { "GetVolumeInformationW", (void*)hk_GetVolumeInformationW },
    };
    size_t i;
    if (!symbol) return 0;
    for (i = 0; i < sizeof hooks / sizeof hooks[0]; i++) {
        if (!strcmp(symbol, hooks[i].name)) { *target = hooks[i].fn; return 1; }
    }
    if (g_gl.drive_map_active) {
        for (i = 0; i < sizeof file_hooks / sizeof file_hooks[0]; i++) {
            if (!strcmp(symbol, file_hooks[i].name)) {
                *target = file_hooks[i].fn;
                return 1;
            }
        }
    }
    return 0;
}
