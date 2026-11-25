/* bind.c -- import binding, TLS and .pdata registration.
 *
 * Binding policy, in order:
 *   1. a policy boundary (module, family prefix or hosted.json glob) -> a
 *      boundary stub that records the call and stops the run;
 *   2. a hosted.json symbol -> the gdk-host proxy DLL through an observation
 *      stub, so the stage and the call are recorded;
 *   3. an ordinary Windows module (allowlist) -> the real export, resolved
 *      through our own export walker so a forwarded export is followed;
 *   4. anything else -> an unbound trap stub that names module, symbol,
 *      caller RVA and arguments, then stops the run cleanly.
 *
 * Every stub is a per-import trampoline (stub.S) with its own data block.
 */
#include "gl.h"

#include "bind_tables.h"

#include <string.h>

#define GL_STUB_DATA_MAGIC 0x474C5354u   /* "GLST" */

/* The image currently being bound.  The main guest and every companion DLL
 * use the same binder; the context keeps base/RVA arithmetic honest. */
static gl_bind_image* g_bind;
static gl_bind_image  g_main_bind;

#define BIND_IMAGE (g_bind->image)
#define BIND_BASE  (g_bind->actual_base)
#define BIND_SIZE  (g_bind->size_of_image)
#define BIND_FILE  (g_bind->file)
#define BIND_NAME  (g_bind->name ? g_bind->name : "")

static int ci_equal(const char* a, const char* b)
{
    while (*a && *b) {
        char x = *a, y = *b;
        if (x >= 'A' && x <= 'Z') x = (char)(x - 'A' + 'a');
        if (y >= 'A' && y <= 'Z') y = (char)(y - 'A' + 'a');
        if (x != y) return 0;
        a++; b++;
    }
    return *a == '\0' && *b == '\0';
}

static int ci_prefix(const char* text, const char* prefix)
{
    while (*prefix) {
        char x = *text, y = *prefix;
        if (!x) return 0;
        if (x >= 'A' && x <= 'Z') x = (char)(x - 'A' + 'a');
        if (y >= 'A' && y <= 'Z') y = (char)(y - 'A' + 'a');
        if (x != y) return 0;
        text++; prefix++;
    }
    return 1;
}

/* '*' matches any run; the policy tables only use a trailing star. */
static int ci_glob(const char* pattern, const char* text)
{
    while (*pattern) {
        if (*pattern == '*') {
            pattern++;
            if (!*pattern) return 1;
            while (*text) {
                if (ci_glob(pattern, text)) return 1;
                text++;
            }
            return ci_glob(pattern, text);
        }
        {
            char x = *text, y = *pattern;
            if (!x) return 0;
            if (x >= 'A' && x <= 'Z') x = (char)(x - 'A' + 'a');
            if (y >= 'A' && y <= 'Z') y = (char)(y - 'A' + 'a');
            if (x != y) return 0;
        }
        text++; pattern++;
    }
    return *text == '\0';
}

static int is_boundary_module(const char* module)
{
    int i;
    for (i = 0; i < gl_boundary_module_count; i++) {
        if (ci_equal(module, gl_boundary_modules[i])) return 1;
    }
    return 0;
}

static int is_family_boundary(const char* symbol)
{
    static const char* families[] = {
        "XUser", "XStore", "XGameSave", "XToken", "XIdentity",
        "XLicense", "XEntitlement"
    };
    size_t i;
    for (i = 0; i < sizeof(families) / sizeof(families[0]); i++) {
        if (ci_prefix(symbol, families[i])) return 1;
    }
    return 0;
}

static int is_boundary(const char* module, const char* symbol)
{
    char key[320];
    int i;
    if (is_boundary_module(module)) return 1;
    if (is_family_boundary(symbol)) return 1;
    _snprintf(key, sizeof(key) - 1, "%s!%s", module, symbol);
    key[sizeof(key) - 1] = '\0';
    for (i = 0; i < gl_boundary_glob_count; i++) {
        if (ci_glob(gl_boundary_globs[i], key)) return 1;
    }
    return 0;
}

static int is_host_native_module(const char* module)
{
    int i;
    if (ci_prefix(module, "api-ms-win-") || ci_prefix(module, "ext-ms-")) return 1;
    for (i = 0; i < gl_host_native_module_count; i++) {
        if (ci_equal(module, gl_host_native_modules[i])) return 1;
    }
    return 0;
}

int gl_ci_equal(const char* a, const char* b) { return ci_equal(a, b); }
int gl_is_boundary_module(const char* module) { return is_boundary_module(module); }
int gl_is_host_native_module(const char* module) { return is_host_native_module(module); }

/* --deny-module / --deny-network.  Matches the basename case-insensitively,
 * with or without ".dll". */
int gl_module_denied(const char* module, int* reason)
{
    char base[160];
    const char* b = module;
    const char* p;
    int i;
    if (!module) return 0;
    for (p = module; *p; p++) if (*p == '\\' || *p == '/') b = p + 1;
    strncpy(base, b, sizeof base - 1);
    base[sizeof base - 1] = '\0';
    if (!strchr(base, '.') && strlen(base) + 4 < sizeof base) strcat(base, ".dll");
    for (i = 0; i < g_gl.opt.deny_count; i++) {
        char want[160];
        strncpy(want, g_gl.opt.deny[i], sizeof want - 1);
        want[sizeof want - 1] = '\0';
        if (!strchr(want, '.') && strlen(want) + 4 < sizeof want) strcat(want, ".dll");
        if (ci_equal(base, want)) {
            if (reason) *reason = GL_REASON_DENY_MODULE;
            return 1;
        }
    }
    if (g_gl.opt.deny_network) {
        for (i = 0; gl_network_modules[i]; i++) {
            if (ci_equal(base, gl_network_modules[i])) {
                if (reason) *reason = GL_REASON_DENY_NETWORK;
                return 1;
            }
        }
    }
    return 0;
}

static const gl_hosted_entry* find_hosted(const char* module, const char* symbol)
{
    int i;
    /* An exact entry always wins over a wildcard family: a promoted concrete
     * symbol (for example XGameEventWrite, abi="exact") must not be shadowed
     * by the abi="source" XGameEvent* glob that sorts before it. */
    for (i = 0; i < gl_hosted_count; i++) {
        const gl_hosted_entry* e = &gl_hosted_table[i];
        if (!ci_equal(module, e->module)) continue;
        if (strpbrk(e->symbol, "*?") != NULL) continue;
        if (ci_equal(e->symbol, symbol)) return e;
    }
    for (i = 0; i < gl_hosted_count; i++) {
        const gl_hosted_entry* e = &gl_hosted_table[i];
        if (!ci_equal(module, e->module)) continue;
        if (ci_glob(e->symbol, symbol)) return e;
    }
    return NULL;
}

/* Guest CRT shutdown paths that would terminate the loader process. */
static int exit_hook_for(const char* symbol, void** target)
{
    if (ci_equal(symbol, "ExitThread") || ci_equal(symbol, "RtlExitUserThread")) {
        *target = (void*)&gl_guest_exit_thread;
        return 1;
    }
    if (ci_equal(symbol, "ExitProcess") ||
        ci_equal(symbol, "_exit") || ci_equal(symbol, "_Exit") ||
        ci_equal(symbol, "quick_exit") || ci_equal(symbol, "exit") ||
        ci_equal(symbol, "RtlExitUserProcess")) {
        *target = (void*)&gl_guest_exit_arg0;
        return 1;
    }
    if (ci_equal(symbol, "TerminateProcess")) {
        *target = (void*)&gl_guest_exit_arg1;
        return 1;
    }
    if (ci_equal(symbol, "_cexit") || ci_equal(symbol, "abort")) {
        *target = (void*)&gl_guest_exit_void;
        return 1;
    }
    return 0;
}

static int stage_for_symbol(const char* module, const char* symbol)
{
    if (ci_equal(module, "XGameRuntime.dll")) {
        if (strstr(symbol, "XGameRuntimeInitialize")) return GL_STAGE_XGAME_INIT;
        if (ci_prefix(symbol, "XPackage")) return GL_STAGE_PACKAGE_MOUNT;
    }
    if (ci_equal(module, "d3d12_xs.dll") || ci_equal(module, "d3d12.dll") ||
        ci_prefix(symbol, "D3D12")) {
        return GL_STAGE_D3D12;
    }
    if (ci_equal(module, "XAudio2_9.dll") || ci_prefix(module, "X3DAudio") ||
        ci_prefix(module, "XAPOFX") || ci_prefix(symbol, "XAudio2") ||
        ci_equal(symbol, "CreateSourceVoice") || ci_equal(symbol, "CreateFX")) {
        return GL_STAGE_AUDIO;
    }
    return -1;
}

/* ---- stub pool ------------------------------------------------------- */

extern uint8_t gl_stub_template[];
extern uint8_t gl_stub_end[];
extern uint8_t gl_stub_imm0[];
extern uint8_t gl_stub_imm1[];
extern uint8_t gl_stub_imm2[];

/* Stubs are handed to the guest as function pointers (they are written into
 * the guest IAT), so a stub that has been issued must never move or be freed.
 * The pool is therefore one reserved address range that is committed lazily:
 * growing it commits more pages in place and never relocates earlier stubs.
 * (An earlier version reallocated the whole pool and VirtualFree'd the old
 * range, which left every already-bound import pointing at freed memory once
 * the pool grew past the first 64 KiB - reproducible with >624 imports.) */
#define GL_STUB_RESERVE   ((size_t)64 << 20)   /* 64 MiB of address space */
#define GL_STUB_COMMIT    ((size_t)64 << 10)   /* commit granularity: 64 KiB */

static void* pool_alloc(size_t size)
{
    size_t align = 16;
    size_t at;
    if (!g_gl.stub_pool) {
        g_gl.stub_pool = (uint8_t*)VirtualAlloc(NULL, GL_STUB_RESERVE,
                                                MEM_RESERVE,
                                                PAGE_EXECUTE_READWRITE);
        if (!g_gl.stub_pool) return NULL;
        g_gl.stub_cap = GL_STUB_RESERVE;
        g_gl.stub_used = 0;
        g_gl.stub_committed = 0;
    }
    at = (g_gl.stub_used + align - 1) & ~(align - 1);
    if (at + size > g_gl.stub_cap) {
        /* Reserved range exhausted: a documented bound, never a relocation. */
        return NULL;
    }
    if (at + size > g_gl.stub_committed) {
        size_t need = at + size;
        size_t rounded = (need + GL_STUB_COMMIT - 1) & ~(GL_STUB_COMMIT - 1);
        void* got;
        if (rounded > g_gl.stub_cap) rounded = g_gl.stub_cap;
        got = VirtualAlloc(g_gl.stub_pool + g_gl.stub_committed,
                           rounded - g_gl.stub_committed,
                           MEM_COMMIT, PAGE_EXECUTE_READWRITE);
        if (!got) return NULL;
        g_gl.stub_committed = rounded;
    }
    g_gl.stub_used = at + size;
    return g_gl.stub_pool + at;
}

void* gl_make_stub(gl_stub_data* data)
{
    size_t size = (size_t)(gl_stub_end - gl_stub_template);
    size_t imm0 = (size_t)(gl_stub_imm0 - gl_stub_template);
    size_t imm1 = (size_t)(gl_stub_imm1 - gl_stub_template);
    size_t imm2 = (size_t)(gl_stub_imm2 - gl_stub_template);
    uint8_t* code = (uint8_t*)pool_alloc(size);
    uint64_t value;
    if (!code) return NULL;
    memcpy(code, gl_stub_template, size);
    value = (uint64_t)(uintptr_t)data;
    memcpy(code + imm0, &value, sizeof(value));
    value = (uint64_t)(uintptr_t)&gl_stub_dispatch;
    memcpy(code + imm1, &value, sizeof(value));
    value = (uint64_t)(uintptr_t)&gl_stub_stop_trampoline;
    memcpy(code + imm2, &value, sizeof(value));
    FlushInstructionCache(GetCurrentProcess(), code, size);
    return code;
}

/* ---- observation dispatch ------------------------------------------- */

void* gl_stub_dispatch(gl_stub_data* data, uint64_t* regs, uint64_t* stack)
{
    uint64_t ret = stack[0];
    uint64_t args[6];
    uint32_t rva;
    gl_call_rec* rec;

    if (!data || data->magic != GL_STUB_DATA_MAGIC) {
        gl_record_failure(GL_FAIL_LOAD, "guest-loader", "stub",
                          "corrupt stub data", 0, 0);
        return NULL;
    }
    InterlockedIncrement(&data->calls);
    args[0] = regs[0];
    args[1] = regs[1];
    args[2] = regs[2];
    args[3] = regs[3];
    args[4] = stack[1];
    args[5] = stack[2];
    rva = gl_va_to_rva(ret);

    AcquireSRWLockExclusive(&g_gl.lock);
    if (g_gl.crt_started && data->binding != GL_BIND_EXIT &&
        data->binding != GL_BIND_LOADER_HOOK &&
        data->binding != GL_BIND_HOST_NATIVE &&
        !(g_gl.stage_mask & (1 << GL_STAGE_MAIN))) {
        char evidence[320];
        snprintf(evidence, sizeof(evidence),
                 "inferred: first non-system import call %s!%s from RVA %s",
                 data->module, data->symbol,
                 rva == 0xFFFFFFFFu ? "external" : "guest image");
        if (rva != 0xFFFFFFFFu) {
            char* tail = evidence + strlen(evidence);
            _snprintf(tail, (size_t)(evidence + sizeof(evidence) - tail),
                      " 0x%X", rva);
        }
        gl_mark_stage(GL_STAGE_MAIN, evidence);
    }
    if (data->stage >= 0) {
        char evidence[320];
        snprintf(evidence, sizeof(evidence), "%s!%s called from RVA 0x%X",
                 data->module, data->symbol,
                 rva == 0xFFFFFFFFu ? 0u : rva);
        gl_mark_stage(data->stage, evidence);
    }

    if (g_gl.call_count < GL_MAX_CALLS) {
        if (g_gl.call_count == g_gl.call_cap) {
            int cap = g_gl.call_cap ? g_gl.call_cap * 2 : 32;
            gl_call_rec* grown = (gl_call_rec*)realloc(
                g_gl.calls, (size_t)cap * sizeof(gl_call_rec));
            if (grown) {
                g_gl.calls = grown;
                g_gl.call_cap = cap;
            }
        }
        if (g_gl.call_count < g_gl.call_cap) {
            rec = &g_gl.calls[g_gl.call_count++];
            memset(rec, 0, sizeof(*rec));
            strncpy(rec->module, data->module, sizeof(rec->module) - 1);
            strncpy(rec->symbol, data->symbol, sizeof(rec->symbol) - 1);
            rec->binding = data->binding;
            rec->stage = data->stage;
            rec->caller_rva = rva;
            memcpy(rec->args, args, sizeof(args));
            rec->nargs = 6;
        }
    } else {
        g_gl.calls_truncated = 1;
    }
    ReleaseSRWLockExclusive(&g_gl.lock);
    if (g_gl.opt.verbose) {
        gl_dbg("call: %s!%s binding=%d caller=0x%X",
               data->module, data->symbol, data->binding,
               rva == 0xFFFFFFFFu ? 0u : rva);
    }

    if ((data->binding == GL_BIND_HOSTED || data->binding == GL_BIND_EXIT ||
         data->binding == GL_BIND_LOADER_HOOK ||
         data->binding == GL_BIND_HOST_NATIVE ||
         data->binding == GL_BIND_REFUSAL ||
         data->binding == GL_BIND_COMPANION ||
         data->binding == GL_BIND_FIXTURE) && data->target) {
        return data->target;
    }
    if (data->binding == GL_BIND_BOUNDARY) {
        const char* why =
            data->reason == GL_REASON_DENY_NETWORK
                ? "boundary reached: network module denied by --deny-network; the run stops here"
            : data->reason == GL_REASON_DENY_MODULE
                ? "boundary reached: module denied by --deny-module; the run stops here"
                : "boundary reached: the import is a policy boundary "
                  "(identity, Store, save, token or ERA control); the run stops here";
        gl_record_failure(GL_FAIL_BOUNDARY, data->module, data->symbol, why,
                          rva, args[0]);
    } else if (data->binding == GL_BIND_ABI_REFUSED) {
        char why[640];
        snprintf(why, sizeof(why),
                 "ABI gate: %s!%s declares abi=\"%s\" (host-defined), not a "
                 "proven-exact ABI; the loader refuses to bind it into the "
                 "guest IAT. Pass --allow-source-abi only for self-compiled "
                 "fixtures.",
                 data->module, data->symbol,
                 data->abi[0] ? data->abi : "unknown");
        gl_record_failure(GL_FAIL_ABI, data->module, data->symbol, why,
                          rva, args[0]);
    } else {
        gl_record_failure(GL_FAIL_UNBOUND, data->module, data->symbol,
                "unbound import called: no catalogued host binding and no "
                "host-native export; the run stops here",
                rva, args[0]);
    }
    return NULL;
}

static gl_stub_data* g_last_stub;

static int stub_for(const char* module, const char* symbol, int binding,
                    void* target, int stage, void** out_code)
{
    gl_stub_data* data = (gl_stub_data*)calloc(1, sizeof(gl_stub_data));
    g_last_stub = data;
    void* code;
    if (!data) return 0;
    data->magic = GL_STUB_DATA_MAGIC;
    data->binding = binding;
    strncpy(data->module, module, sizeof(data->module) - 1);
    data->module[sizeof(data->module) - 1] = '\0';
    strncpy(data->symbol, symbol, sizeof(data->symbol) - 1);
    data->symbol[sizeof(data->symbol) - 1] = '\0';
    data->target = target;
    data->stage = stage;
    code = gl_make_stub(data);
    if (!code) return 0;
    *out_code = code;
    return 1;
}

void* gl_observed_stub(const char* module, const char* symbol, int binding,
                       void* target, int stage)
{
    void* code = NULL;
    void* result;
    AcquireSRWLockExclusive(&g_gl.lock);
    result = stub_for(module, symbol, binding, target, stage, &code) ? code : NULL;
    ReleaseSRWLockExclusive(&g_gl.lock);
    return result;
}

/* ---- host-native export resolution (with forwarders) ----------------- */

static int load_module(const char* module, HMODULE* out)
{
    wchar_t wide[300];
    wchar_t system[MAX_PATH];
    wchar_t full[MAX_PATH + 300];
    HMODULE h;
    int n = MultiByteToWideChar(CP_ACP, 0, module, -1, wide, 300);
    UINT sys_len;
    if (n <= 0) return 0;

    h = LoadLibraryExW(wide, NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (h) { *out = h; return 1; }

    sys_len = GetSystemDirectoryW(system, MAX_PATH);
    if (sys_len == 0 || sys_len >= MAX_PATH) return 0;
    _snwprintf(full, MAX_PATH + 300 - 1, L"%s\\%s", system, wide);
    if (wcsstr(wide, L".dll") == NULL) {
        wcscat(full, L".dll");
    }
    h = LoadLibraryExW(full, NULL, LOAD_LIBRARY_SEARCH_SYSTEM32 |
                                  LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR);
    if (!h) return 0;
    *out = h;
    return 1;
}

/* A forwarder names its target by module name only.  The target of one of our
 * own fixture forwarders lives beside the forwarder, so fall back to the
 * anchor module's directory before giving up.  When companion mapping is on
 * and the target is a DLL beside the guest, it is mapped by us (never handed
 * to the OS loader); otherwise the OS loader is used for a --bind fixture. */
static int load_module_beside(HMODULE anchor, const char* module, HMODULE* out)
{
    char anchor_path[MAX_PATH];
    char candidate[MAX_PATH * 2];
    char* slash;
    DWORD n;
    HMODULE h;
    gl_companion* c;
    if (!anchor || !module) return 0;

    c = gl_companion_by_handle((const void*)anchor);
    if (c && c->path[0]) {
        strncpy(anchor_path, c->path, sizeof(anchor_path) - 1);
        anchor_path[sizeof(anchor_path) - 1] = '\0';
        n = (DWORD)strlen(anchor_path);
    } else {
        n = GetModuleFileNameA(anchor, anchor_path, (DWORD)sizeof(anchor_path));
        if (n == 0 || n >= sizeof(anchor_path)) return 0;
    }
    slash = strrchr(anchor_path, '\\');
    if (!slash) return 0;
    *slash = '\0';

    if (g_gl.opt.companion_dlls) {
        char guest_copy[MAX_PATH * 2];
        if (gl_companion_file_exists(module, guest_copy, sizeof guest_copy)) {
            char why[192];
            if (gl_companion_map_and_bind(module, why, sizeof why)) {
                gl_companion* target = gl_companion_by_name(module);
                if (target && target->mapped) {
                    *out = (HMODULE)(uintptr_t)target->base;
                    return 1;
                }
            }
            return 0;   /* fail closed: never fall back to the OS loader */
        }
    }

    _snprintf(candidate, sizeof(candidate) - 1, "%s\\%s%s", anchor_path, module,
              strstr(module, ".dll") || strstr(module, ".DLL") ? "" : ".dll");
    candidate[sizeof(candidate) - 1] = '\0';
    h = LoadLibraryExA(candidate, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                                       LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!h) h = LoadLibraryA(candidate);
    if (!h) return 0;
    *out = h;
    return 1;
}

/* Walk the export directory of a loaded module.  Returns 1 on success and
 * follows forwarded exports recursively, recording the chain. */
static int resolve_export_in(HMODULE hmod, const char* name, int ordinal,
                             void** out, int* forwarded, char* chain,
                             size_t chain_len, int depth)
{
    uint8_t* base = (uint8_t*)hmod;
    IMAGE_DOS_HEADER* dos = (IMAGE_DOS_HEADER*)base;
    IMAGE_NT_HEADERS64* nt;
    IMAGE_DATA_DIRECTORY dir;
    IMAGE_EXPORT_DIRECTORY* exp;
    uint32_t* names = NULL;
    uint16_t* ordinals = NULL;
    uint32_t* functions = NULL;
    uint32_t index = 0xFFFFFFFFu;
    uint32_t i;
    uint32_t rva;
    uint32_t exp_start;
    uint32_t exp_end;

    if (depth > 8) return 0;
    if (!hmod) return 0;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) return 0;
    nt = (IMAGE_NT_HEADERS64*)(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE ||
        nt->OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC) return 0;

    dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXPORT];
    if (!dir.VirtualAddress || !dir.Size) return 0;
    exp = (IMAGE_EXPORT_DIRECTORY*)(base + dir.VirtualAddress);
    names = (uint32_t*)(base + exp->AddressOfNames);
    ordinals = (uint16_t*)(base + exp->AddressOfNameOrdinals);
    functions = (uint32_t*)(base + exp->AddressOfFunctions);
    exp_start = dir.VirtualAddress;
    exp_end = dir.VirtualAddress + dir.Size;

    if (ordinal >= 0) {
        int64_t slot = (int64_t)ordinal - (int64_t)exp->Base;
        if (slot < 0 || (uint32_t)slot >= exp->NumberOfFunctions) return 0;
        index = (uint32_t)slot;
    } else {
        for (i = 0; i < exp->NumberOfNames; i++) {
            const char* candidate = (const char*)(base + names[i]);
            if (strcmp(candidate, name) == 0) { index = ordinals[i]; break; }
        }
        if (index == 0xFFFFFFFFu) return 0;
    }
    rva = functions[index];
    if (rva == 0) return 0;

    if (rva >= exp_start && rva < exp_end) {
        /* Forwarder string "OTHER.Dll.Func" or "OTHER.#123". */
        const char* forward = (const char*)(base + rva);
        const char* dot = strrchr(forward, '.');
        char target_module[160];
        char target_symbol[GL_SYMBOL_CAP];
        size_t module_len;
        HMODULE next = NULL;
        int next_ordinal = -1;
        if (!dot) return 0;
        module_len = (size_t)(dot - forward);
        if (module_len == 0 || module_len >= sizeof(target_module)) return 0;
        memcpy(target_module, forward, module_len);
        target_module[module_len] = '\0';
        if (strlen(dot + 1) >= sizeof(target_symbol)) return 0;
        memcpy(target_symbol, dot + 1, strlen(dot + 1) + 1);
        if (target_symbol[0] == '#') next_ordinal = atoi(target_symbol + 1);
        if (!load_module(target_module, &next) &&
            !load_module_beside(hmod, target_module, &next)) {
            return 0;
        }
        *forwarded = 1;
        if (chain_len) {
            char entry[200];
            _snprintf(entry, sizeof(entry) - 1, "%s!%s -> ", target_module,
                      target_symbol);
            entry[sizeof(entry) - 1] = '\0';
            strncat(chain, entry, chain_len - strlen(chain) - 1);
        }
        return resolve_export_in(next, target_symbol, next_ordinal, out,
                                 forwarded, chain, chain_len, depth + 1);
    }
    *out = base + rva;
    return 1;
}

static int resolve_host_native(const char* module, const char* symbol,
                               int ordinal, void** out, int* forwarded,
                               char* chain, size_t chain_len)
{
    HMODULE h = NULL;
    if (!load_module(module, &h)) return 0;
    *forwarded = 0;
    if (resolve_export_in(h, symbol, ordinal, out, forwarded, chain,
                          chain_len, 0)) {
        return 1;
    }
    /* API-set modules may present no on-disk export table; the OS loader can
     * still resolve them, so fall back to GetProcAddress (forwards included
     * by the OS). */
    if (ordinal >= 0) {
        void* p = (void*)GetProcAddress(h, (LPCSTR)(uintptr_t)ordinal);
        if (!p) return 0;
        *out = p;
        return 1;
    }
    {
        void* p = (void*)GetProcAddress(h, symbol);
        if (!p) return 0;
        *out = p;
        return 1;
    }
}

int gl_resolve_export(void* hmod, const char* name, int ordinal, void** out)
{
    int forwarded = 0;
    char chain[256];
    chain[0] = '\0';
    return resolve_export_in((HMODULE)hmod, name ? name : "", ordinal, out, &forwarded,
                             chain, sizeof chain, 0);
}

/* ---- proxy loading --------------------------------------------------- */

static void load_proxy(void)
{
    char exe[MAX_PATH];
    char candidate[MAX_PATH];
    DWORD n;
    const char* slash;
    HMODULE h = NULL;

    g_gl.proxy_loaded = 0;
    g_gl.proxy_error[0] = '\0';

    if (g_gl.opt.proxy_path && g_gl.opt.proxy_path[0]) {
        strncpy(candidate, g_gl.opt.proxy_path, sizeof(candidate) - 1);
    } else {
        n = GetModuleFileNameA(NULL, exe, (DWORD)sizeof(exe));
        if (n == 0 || n >= sizeof(exe)) {
            strncpy(g_gl.proxy_error, "cannot locate guest-loader.exe",
                    sizeof(g_gl.proxy_error) - 1);
            return;
        }
        slash = strrchr(exe, '\\');
        if (!slash) {
            strncpy(g_gl.proxy_error, "cannot locate the tool directory",
                    sizeof(g_gl.proxy_error) - 1);
            return;
        }
        _snprintf(candidate, sizeof(candidate) - 1, "%.*s\\gdkhost_proxy.dll",
                  (int)(slash - exe), exe);
        candidate[sizeof(candidate) - 1] = '\0';
    }
    strncpy(g_gl.proxy_path, candidate, sizeof(g_gl.proxy_path) - 1);

    if (gl_path_in_package(candidate)) {
        _snprintf(g_gl.proxy_error, sizeof(g_gl.proxy_error) - 1,
                  "refused: the proxy path is inside the retail package tree");
        g_gl.proxy_error[sizeof(g_gl.proxy_error) - 1] = '\0';
        return;
    }

    h = LoadLibraryExA(candidate, NULL,
                       LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                       LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!h) h = LoadLibraryA(candidate);
    if (!h) {
        _snprintf(g_gl.proxy_error, sizeof(g_gl.proxy_error) - 1,
                  "gdk-host proxy not loadable (error %lu): %s",
                  (unsigned long)GetLastError(), candidate);
        g_gl.proxy_error[sizeof(g_gl.proxy_error) - 1] = '\0';
        return;
    }
    g_gl.proxy = (void*)h;
    g_gl.proxy_loaded = 1;
}

static void* proxy_api(const gl_hosted_entry* entry)
{
    void* fn;
    if (!g_gl.proxy_loaded) return NULL;
    fn = (void*)GetProcAddress((HMODULE)g_gl.proxy, entry->api);
    if (!fn) return NULL;
    /* Ordinal resolvers return the verified host export (or NULL). */
    if (entry->kind == GL_HOSTED_RESOLVER || strstr(entry->api, "_resolve_ordinal")) {
        typedef void* (*resolver_fn)(void);
        return ((resolver_fn)fn)();
    }
    return fn;
}

/* A --bind module=path mapping loads one of our own fixture DLLs and resolves
 * its exports with the same walker used for system modules, so a forwarded
 * export chain is followed here too. */
static int resolve_fixture_module(const char* module, const char* symbol,
                                  int ordinal, void** out, int* forwarded,
                                  char* chain, size_t chain_len)
{
    const char* dll = NULL;
    HMODULE h;
    int i;
    for (i = 0; i < g_gl.opt.bind_count; i++) {
        if (ci_equal(module, g_gl.opt.binds[i].module)) {
            dll = g_gl.opt.binds[i].dll;
            break;
        }
    }
    if (!dll) return 0;
    if (gl_path_in_package(dll)) {
        if (g_gl.opt.verbose) {
            gl_dbg("fixture module %s: refused (package tree): %s", module, dll);
        }
        return 0;
    }
    h = LoadLibraryExA(dll, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                                   LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!h) h = LoadLibraryA(dll);
    if (!h) {
        if (g_gl.opt.verbose) {
            gl_dbg("fixture module %s: load failed (error %lu) for %s",
                   module, (unsigned long)GetLastError(), dll);
        }
        return 0;
    }
    if (g_gl.opt.verbose) gl_dbg("fixture module %s: loaded %s", module, dll);
    *forwarded = 0;
    if (!resolve_export_in(h, symbol, ordinal, out, forwarded, chain,
                           chain_len, 0)) {
        if (g_gl.opt.verbose) {
            gl_dbg("fixture module %s: export %s not resolved", module, symbol);
        }
        return 0;
    }
    return 1;
}

int gl_load_fixture_module(const char* module, void** out)
{
    int i;
    HMODULE h;
    for (i = 0; i < g_gl.opt.bind_count; i++) {
        if (!ci_equal(module, g_gl.opt.binds[i].module)) continue;
        if (gl_path_in_package(g_gl.opt.binds[i].dll)) return 0;
        h = LoadLibraryExA(g_gl.opt.binds[i].dll, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
                                                      LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (!h) h = LoadLibraryA(g_gl.opt.binds[i].dll);
        if (!h) return 0;
        *out = (void*)h;
        return 1;
    }
    return 0;
}

/* Exit / unhandled-filter / loader hooks, also used for dynamic lookups. */
int gl_special_target(const char* symbol, void** target, int* binding)
{
    if (ci_equal(symbol, "SetUnhandledExceptionFilter")) {
        *target = (void*)&gl_set_unhandled_filter_hook;
        *binding = GL_BIND_LOADER_HOOK;
        return 1;
    }
    if (gl_loader_hook_for(symbol, target)) {
        *binding = GL_BIND_LOADER_HOOK;
        return 1;
    }
    if (exit_hook_for(symbol, target)) {
        *binding = GL_BIND_EXIT;
        return 1;
    }
    return 0;
}

/* ---- import table walking ------------------------------------------- */

static gl_import_rec* new_import(void)
{
    if (g_gl.import_count == g_gl.import_cap) {
        int cap = g_gl.import_cap ? g_gl.import_cap * 2 : 64;
        gl_import_rec* grown;
        if (cap > GL_MAX_IMPORTS) cap = GL_MAX_IMPORTS;
        if (cap <= g_gl.import_cap) return NULL;
        grown = (gl_import_rec*)realloc(g_gl.imports,
                                        (size_t)cap * sizeof(gl_import_rec));
        if (!grown) return NULL;
        g_gl.imports = grown;
        g_gl.import_cap = cap;
    }
    memset(&g_gl.imports[g_gl.import_count], 0, sizeof(gl_import_rec));
    g_gl.imports[g_gl.import_count].ordinal = -1;
    g_gl.imports[g_gl.import_count].stage = -1;
    return &g_gl.imports[g_gl.import_count++];
}

static int read_name(uint32_t rva, char* out, size_t out_len)
{
    size_t avail, limit;
    const char* name;
    const char* end;
    if (!g_bind || !rva || rva >= BIND_SIZE ||
        BIND_SIZE - rva <= offsetof(IMAGE_IMPORT_BY_NAME, Name) || !out_len)
        return 0;
    avail = (size_t)(BIND_SIZE - rva) - offsetof(IMAGE_IMPORT_BY_NAME, Name);
    name = (const char*)BIND_IMAGE + rva + offsetof(IMAGE_IMPORT_BY_NAME, Name);
    limit = avail < out_len ? avail : out_len;
    end = memchr(name, '\0', limit);
    if (!end || end == name) return 0;
    memcpy(out, name, (size_t)(end - name) + 1);
    return 1;
}

static int bind_one(gl_import_rec* rec, const char* module, const char* symbol,
                    int ordinal, int kind, uint32_t iat_rva)
{
    void* code = NULL;
    rec->kind = kind;
    rec->ordinal = ordinal;
    rec->iat_rva = iat_rva;
    rec->iat_va = (g_bind ? BIND_BASE : 0) + iat_rva;
    strncpy(rec->module, module, sizeof(rec->module) - 1);
    strncpy(rec->symbol, symbol, sizeof(rec->symbol) - 1);
    strncpy(rec->image, BIND_NAME, sizeof(rec->image) - 1);
    rec->stage = stage_for_symbol(module, symbol);

    if (is_boundary(module, symbol)) {
        rec->binding = GL_BIND_BOUNDARY;
        rec->stage = -1;
        if (!stub_for(rec->module, rec->symbol, GL_BIND_BOUNDARY, NULL, -1,
                      &code)) {
            strncpy(rec->note, "stub allocation failed", sizeof(rec->note) - 1);
            return 0;
        }
        rec->target = code;
        return 1;
    }

    {
        int reason = 0;
        if (gl_module_denied(module, &reason)) {
            rec->binding = GL_BIND_BOUNDARY;
            rec->stage = -1;
            strncpy(rec->note, reason == GL_REASON_DENY_NETWORK
                                   ? "denied by --deny-network: a call stops the run"
                                   : "denied by --deny-module: a call stops the run",
                    sizeof(rec->note) - 1);
            if (!stub_for(rec->module, rec->symbol, GL_BIND_BOUNDARY, NULL, -1, &code))
                return 0;
            g_last_stub->reason = reason;
            rec->target = code;
            return 1;
        }
    }

    if (is_host_native_module(module)) {
        void* hook = NULL;
        if (gl_loader_hook_for(symbol, &hook)) {
            rec->binding = GL_BIND_LOADER_HOOK;
            rec->resolved = 1;
            rec->stage = -1;
            strncpy(rec->note, "loader hook: dynamic module loads and lookups are classified "
                               "and logged (dynamic_loads)", sizeof(rec->note) - 1);
            if (!stub_for(rec->module, rec->symbol, GL_BIND_LOADER_HOOK, hook, -1, &code))
                return 0;
            rec->target = code;
            return 1;
        }
    }

    if (ci_equal(symbol, "SetUnhandledExceptionFilter")) {
        rec->binding = GL_BIND_LOADER_HOOK;
        rec->resolved = 1;
        rec->stage = -1;
        strncpy(rec->note,
                "loader hook: the guest cannot replace the reporting filter",
                sizeof(rec->note) - 1);
        if (!stub_for(rec->module, rec->symbol, GL_BIND_LOADER_HOOK,
                      (void*)&gl_set_unhandled_filter_hook, -1, &code)) return 0;
        rec->target = code;
        return 1;
    }

    {
        void* exit_target = NULL;
        if (exit_hook_for(symbol, &exit_target)) {
            rec->binding = GL_BIND_EXIT;
            rec->resolved = 1;
            rec->stage = -1;
            strncpy(rec->note,
                    "redirected: guest shutdown returns control to the loader",
                    sizeof(rec->note) - 1);
            if (!stub_for(rec->module, rec->symbol, GL_BIND_EXIT, exit_target,
                          -1, &code)) return 0;
            rec->target = code;
            return 1;
        }
    }

    {
        void* target = NULL;
        int forwarded = 0;
        char chain[256];
        chain[0] = '\0';
        if (resolve_fixture_module(module, symbol, ordinal, &target, &forwarded,
                                   chain, sizeof(chain)) && target) {
            rec->binding = GL_BIND_FIXTURE;
            rec->resolved = 1;
            rec->forwarded = forwarded;
            strncpy(rec->forward_chain, chain, sizeof(rec->forward_chain) - 1);
            strncpy(rec->note, "bound to a self-compiled fixture module",
                    sizeof(rec->note) - 1);
            /* Observe fixture-module calls too, so a failure inside one of
             * our own host bindings still carries the caller RVA and the six
             * raw argument words into run.json. */
            if (!stub_for(rec->module, rec->symbol, GL_BIND_FIXTURE, target,
                          rec->stage, &code)) {
                strncpy(rec->note, "stub allocation failed",
                        sizeof(rec->note) - 1);
                return 0;
            }
            rec->target = code;
            return 1;
        }
    }

    {
        const gl_hosted_entry* hosted = find_hosted(module, symbol);
        if (hosted) {
            strncpy(rec->abi, hosted->abi ? hosted->abi : "unknown",
                    sizeof(rec->abi) - 1);
            /* ABI gate.  A REFUSED entry never calls host code (it returns a
             * documented HRESULT), so it is safe regardless of ABI.  Every
             * other hosted entry must prove an exact ABI before its address
             * may be written into a guest IAT. */
            if (hosted->kind != GL_HOSTED_REFUSAL && !hosted->abi_exact &&
                !gl_source_abi_allowed()) {
                rec->binding = GL_BIND_ABI_REFUSED;
                rec->stage = -1;
                g_gl.abi_refused++;
                _snprintf(rec->note, sizeof(rec->note) - 1,
                          "ABI gate: %s!%s declares abi=\"%s\" (host-defined); "
                          "refusing to bind it into the guest IAT",
                          module, symbol, rec->abi);
                rec->note[sizeof(rec->note) - 1] = '\0';
                gl_add_note("ABI gate refused %s!%s (abi=%s): the hosted entry "
                            "is not proven exact", module, symbol, rec->abi);
                if (!stub_for(rec->module, rec->symbol, GL_BIND_ABI_REFUSED,
                              NULL, -1, &code))
                    return 0;
                strncpy(g_last_stub->abi, rec->abi, sizeof(g_last_stub->abi) - 1);
                rec->target = code;
                return 1;
            }
            if (hosted->kind != GL_HOSTED_REFUSAL && !hosted->abi_exact) {
                strncpy(rec->note,
                        "ABI gate: host-defined ABI accepted because the target "
                        "is a self-compiled fixture (--allow-source-abi)",
                        sizeof(rec->note) - 1);
            }
        }
        if (hosted && hosted->kind == GL_HOSTED_DATA) {
            void* object = g_gl.proxy_loaded
                ? (void*)GetProcAddress((HMODULE)g_gl.proxy, hosted->api) : NULL;
            strncpy(rec->api, hosted->api, sizeof(rec->api) - 1);
            rec->stage = -1;
            if (object) {
                rec->binding = GL_BIND_DATA;
                rec->resolved = 1;
                rec->target = object;
                strncpy(rec->note, "data import: IAT slot holds the address of a gdk-host object",
                        sizeof(rec->note) - 1);
                return 1;
            }
            rec->binding = GL_BIND_TRAP;
            strncpy(rec->note, "data import object unavailable in the proxy", sizeof(rec->note) - 1);
            if (!stub_for(rec->module, rec->symbol, GL_BIND_TRAP, NULL, -1, &code)) return 0;
            rec->target = code;
            return 1;
        }
        if (hosted) {
            void* target = proxy_api(hosted);
            int kind_binding = hosted->kind == GL_HOSTED_REFUSAL ? GL_BIND_REFUSAL : GL_BIND_HOSTED;
            rec->binding = kind_binding;
            strncpy(rec->api, hosted->api, sizeof(rec->api) - 1);
            if (!target) {
                rec->binding = GL_BIND_TRAP;
                rec->stage = -1;
                _snprintf(rec->note, sizeof(rec->note) - 1,
                          "hosted export %s is unavailable%s%s",
                          hosted->api,
                          g_gl.proxy_loaded ? "" : "; proxy not loaded: ",
                          g_gl.proxy_loaded ? "" : g_gl.proxy_error);
                rec->note[sizeof(rec->note) - 1] = '\0';
                if (!stub_for(rec->module, rec->symbol, GL_BIND_TRAP, NULL, -1,
                              &code)) return 0;
                rec->target = code;
                return 1;
            }
            rec->resolved = 1;
            if (kind_binding == GL_BIND_REFUSAL) {
                strncpy(rec->note, "refusal stub: documented HRESULT, logged (hosted.json REFUSED)",
                        sizeof(rec->note) - 1);
            }
            if (!stub_for(rec->module, rec->symbol, kind_binding, target,
                          rec->stage, &code)) {
                strncpy(rec->note, "stub allocation failed", sizeof(rec->note) - 1);
                return 0;
            }
            rec->target = code;
            return 1;
        }
    }

    /* A module that is neither hosted nor host-native may be a companion DLL
     * shipped beside the guest.  Mapping it is recursive: its own imports go
     * through this same binder. */
    if (g_gl.opt.companion_dlls && !is_host_native_module(module)) {
        void* target = NULL;
        int forwarded = 0;
        char chain[256];
        chain[0] = '\0';
        if (gl_companion_resolve(module, symbol, ordinal, &target, &forwarded,
                                 chain, sizeof chain) && target) {
            {
                /* Diagnostic interposition: log the frame buffers the title
                 * hands Bink (a NULL plane crashed Bink's decode workers). */
                extern void* gl_bink_wrap(const char* symbol, void* real);
                if (_strnicmp(module, "Bink2", 5) == 0) {
                    void* w = gl_bink_wrap(symbol, target);
                    if (w) target = w;
                }
            }
            rec->binding = GL_BIND_COMPANION;
            rec->resolved = 1;
            rec->forwarded = forwarded;
            strncpy(rec->forward_chain, chain, sizeof(rec->forward_chain) - 1);
            strncpy(rec->note,
                    "bound to a companion DLL mapped from the guest directory",
                    sizeof(rec->note) - 1);
            if (!stub_for(rec->module, rec->symbol, GL_BIND_COMPANION, target,
                          rec->stage, &code)) {
                strncpy(rec->note, "stub allocation failed", sizeof(rec->note) - 1);
                return 0;
            }
            rec->target = code;
            return 1;
        }
    }

    if (is_host_native_module(module)) {
        void* target = NULL;
        int forwarded = 0;
        char chain[256];
        chain[0] = '\0';
        if (resolve_host_native(module, symbol, ordinal, &target, &forwarded,
                                chain, sizeof(chain)) && target) {
            rec->binding = GL_BIND_HOST_NATIVE;
            rec->resolved = 1;
            rec->forwarded = forwarded;
            strncpy(rec->forward_chain, chain, sizeof(rec->forward_chain) - 1);
            if (g_gl.opt.verbose) {
                /* Verbose builds observe host-native calls too, so a fault
                 * inside a host function still names the last import. */
                if (!stub_for(rec->module, rec->symbol, GL_BIND_HOST_NATIVE,
                              target, -1, &code)) return 0;
                rec->target = code;
            } else {
                rec->target = target;
            }
            return 1;
        }
        rec->binding = GL_BIND_TRAP;
        rec->stage = -1;
        strncpy(rec->note, "host-native module loaded but the export is absent",
                sizeof(rec->note) - 1);
        if (!stub_for(rec->module, rec->symbol, GL_BIND_TRAP, NULL, -1, &code))
            return 0;
        rec->target = code;
        return 1;
    }

    rec->binding = GL_BIND_TRAP;
    rec->stage = -1;
    strncpy(rec->note, "not catalogued, not hosted, not a host-native module",
            sizeof(rec->note) - 1);
    if (!stub_for(rec->module, rec->symbol, GL_BIND_TRAP, NULL, -1, &code))
        return 0;
    rec->target = code;
    return 1;
}

static int bind_thunk_table(gl_import_rec* first, const char* module,
                            uint32_t lookup_rva, uint32_t iat_rva,
                            int kind, int count_hint)
{
    uint64_t* lookup = (uint64_t*)(BIND_IMAGE + lookup_rva);
    uint64_t* iat = (uint64_t*)(BIND_IMAGE + iat_rva);
    uint64_t* snapshot = NULL;
    int i;
    int bound = 0;
    int limit = count_hint;

    /* When a descriptor has no OriginalFirstThunk the IAT itself is the
     * lookup table.  Snapshot it first: writing bound targets into it would
     * otherwise destroy the next iteration's input. */
    if (lookup_rva == iat_rva) {
        size_t available = (iat_rva < BIND_SIZE)
            ? (size_t)(BIND_SIZE - iat_rva) / sizeof(uint64_t) : 0;
        if ((size_t)limit > available) limit = (int)available;
        if (limit <= 0) return 0;
        snapshot = (uint64_t*)malloc((size_t)limit * sizeof(uint64_t));
        if (!snapshot) return 0;
        memcpy(snapshot, lookup, (size_t)limit * sizeof(uint64_t));
        lookup = snapshot;
    }
    for (i = 0; i < limit; i++) {
        uint64_t entry = lookup[i];
        gl_import_rec* rec;
        char symbol[GL_SYMBOL_CAP];
        int ordinal = -1;
        uint32_t name_rva = 0;
        if (entry == 0) break;
        if (entry & 0x8000000000000000ull) {
            ordinal = (int)(entry & 0xFFFFu);
            _snprintf(symbol, sizeof(symbol) - 1, "#%d", ordinal);
            symbol[sizeof(symbol) - 1] = '\0';
        } else {
            name_rva = (uint32_t)(entry & 0x7FFFFFFFu);
            if (name_rva >= BIND_SIZE) break;   /* malformed table */
            if (!read_name(name_rva, symbol, sizeof(symbol))) {
                symbol[0] = '\0';
            }
        }
        {
            /* Bind into a local record first: resolving a companion DLL can
             * recursively append imports and realloc() the array, which would
             * dangle a pointer taken from it before the call. */
            gl_import_rec tmp;
            memset(&tmp, 0, sizeof tmp);
            tmp.ordinal = -1;
            tmp.stage = -1;
            g_last_stub = NULL;
            if (!bind_one(&tmp, module, symbol, ordinal, kind,
                          iat_rva + (uint32_t)i * 8)) {
                free(snapshot);
                return 0;
            }
            rec = new_import();
            if (!rec) {
                free(snapshot);
                return 0;
            }
            *rec = tmp;
            rec->stub = g_last_stub;
            iat[i] = (uint64_t)(uintptr_t)rec->target;
        }
        bound++;
    }
    free(snapshot);
    return bound;
}

int gl_bind_imports_for(const gl_bind_image* img)
{
    IMAGE_NT_HEADERS64* nt;
    IMAGE_DATA_DIRECTORY imp, del;
    uint8_t* image;
    gl_bind_image* previous = g_bind;
    int first_new = g_gl.import_count;
    int delay_desc = 0, delay_imports = 0;
    int ok = 1;

    if (!img || !img->file || !img->image || !img->size_of_image) return 0;
    g_bind = (gl_bind_image*)img;
    nt = (IMAGE_NT_HEADERS64*)
        (BIND_FILE + ((IMAGE_DOS_HEADER*)BIND_FILE)->e_lfanew);
    imp = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];
    del = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT];
    image = BIND_IMAGE;

    load_proxy();

    if (imp.VirtualAddress && imp.Size) {
        IMAGE_IMPORT_DESCRIPTOR* desc =
            (IMAGE_IMPORT_DESCRIPTOR*)(image + imp.VirtualAddress);
        while (desc->Name != 0) {
            const char* module = (const char*)(image + desc->Name);
            uint32_t lookup = desc->OriginalFirstThunk
                              ? desc->OriginalFirstThunk : desc->FirstThunk;
            if (desc->FirstThunk == 0) { desc++; continue; }
            if (!bind_thunk_table(NULL, module, lookup, desc->FirstThunk, 0, 8192)) {
                ok = 0;
                break;
            }
            desc++;
        }
    }

    if (ok && g_gl.opt.verbose) {
        int i;
        for (i = first_new; i < g_gl.import_count; i++) {
            const gl_import_rec* r = &g_gl.imports[i];
            gl_dbg("bind[%s]: %s!%s -> %s%s", BIND_NAME, r->module, r->symbol,
                   r->binding == GL_BIND_HOST_NATIVE ? "host_native" :
                   r->binding == GL_BIND_HOSTED ? "hosted" :
                   r->binding == GL_BIND_BOUNDARY ? "boundary" :
                   r->binding == GL_BIND_FIXTURE ? "fixture" :
                   r->binding == GL_BIND_COMPANION ? "companion" :
                   r->binding == GL_BIND_ABI_REFUSED ? "abi_refused" :
                   r->binding == GL_BIND_EXIT ? "exit_hook" :
                   r->binding == GL_BIND_LOADER_HOOK ? "loader_hook" : "trap",
                   r->binding == GL_BIND_TRAP ? " (would stop)" : "");
        }
    }

    if (ok && g_gl.opt.verbose) {
        int i;
        for (i = first_new; i < g_gl.import_count; i++) {
            const gl_import_rec* r = &g_gl.imports[i];
            uint64_t slot = 0;
            if (r->iat_rva + 8 <= BIND_SIZE) {
                slot = *(uint64_t*)(image + r->iat_rva);
            }
            if (slot == 0) {
                gl_dbg("zero IAT: %s!%s at 0x%X", r->module, r->symbol,
                       r->iat_rva);
            }
            if (ci_equal(r->symbol, "exit") || ci_equal(r->symbol, "_cexit") ||
                ci_equal(r->symbol, "XMemVirtualQuery")) {
                gl_dbg("IAT %s!%s at 0x%X = 0x%llX", r->module, r->symbol,
                       r->iat_rva, (unsigned long long)slot);
            }
        }
    }

    if (ok && del.VirtualAddress && del.Size) {
        IMAGE_DELAYLOAD_DESCRIPTOR* desc =
            (IMAGE_DELAYLOAD_DESCRIPTOR*)(image + del.VirtualAddress);
        int attrs_rva;
        while (desc->DllNameRVA || desc->ImportNameTableRVA ||
               desc->ImportAddressTableRVA) {
            const char* module;
            uint32_t name_rva = desc->DllNameRVA;
            uint32_t int_rva = desc->ImportNameTableRVA;
            uint32_t iat_rva = desc->ImportAddressTableRVA;
            attrs_rva = (desc->Attributes.AllAttributes & 1) != 0;
            delay_desc++;
            if (!attrs_rva) {
                /* VA-based descriptor: convert to RVAs. */
                name_rva = (uint32_t)(name_rva - (uint32_t)BIND_BASE);
                int_rva = (uint32_t)(int_rva - (uint32_t)BIND_BASE);
                iat_rva = (uint32_t)(iat_rva - (uint32_t)BIND_BASE);
            }
            if (name_rva >= BIND_SIZE || iat_rva >= BIND_SIZE) {
                desc++;
                continue;
            }
            module = (const char*)(image + name_rva);
            {
                int bound = bind_thunk_table(NULL, module, int_rva, iat_rva,
                                             1, 8192);
                if (bound < 0) { ok = 0; break; }
                delay_imports += bound;
                if (g_gl.opt.verbose) {
                    gl_dbg("delay[%s]: %s IAT=0x%X INT=0x%X bound=%d",
                           BIND_NAME, module, iat_rva, int_rva, bound);
                }
            }
            desc++;
        }
    }

    if (!img->is_companion) {
        g_gl.delay_descriptor_count += delay_desc;
        g_gl.delay_import_count += delay_imports;
    } else {
        int i;
        for (i = 0; i < g_gl.companion_count; i++) {
            gl_companion* c = &g_gl.companions[i];
            if (c->mapped && c->base == img->actual_base) {
                c->delay_descriptor_count = delay_desc;
                c->delay_import_count = delay_imports;
                c->import_count = g_gl.import_count - first_new;
                break;
            }
        }
    }
    g_bind = previous;
    return ok;
}

int gl_bind_imports(void)
{
    memset(&g_main_bind, 0, sizeof g_main_bind);
    g_main_bind.image = (uint8_t*)(uintptr_t)g_gl.actual_base;
    g_main_bind.file = g_gl.file;
    g_main_bind.size_of_image = g_gl.size_of_image;
    g_main_bind.actual_base = g_gl.actual_base;
    g_main_bind.preferred_base = g_gl.preferred_base;
    g_main_bind.name = g_gl.target_name;
    g_main_bind.is_companion = 0;
    return gl_bind_imports_for(&g_main_bind);
}

/* ---- TLS ------------------------------------------------------------- */

int gl_setup_tls(void)
{
    IMAGE_NT_HEADERS64* nt = (IMAGE_NT_HEADERS64*)
        (g_gl.file + ((IMAGE_DOS_HEADER*)g_gl.file)->e_lfanew);
    IMAGE_DATA_DIRECTORY dir =
        nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_TLS];
    IMAGE_TLS_DIRECTORY64* tls;
    uint8_t* image = (uint8_t*)(uintptr_t)g_gl.actual_base;
    DWORD index;
    uint64_t start_rva, index_rva;
    size_t raw_size, total_size;
    uint8_t* block;

    g_gl.tls_present = 0;
    g_gl.tls_callback_count = 0;
    g_gl.tls_data_size = 0;
    if (!dir.VirtualAddress || !dir.Size) {
        return 0;
    }
    g_gl.tls_present = 1;
    tls = (IMAGE_TLS_DIRECTORY64*)(image + dir.VirtualAddress);

    /* Preferred: lend the loader's own static TLS slot (tlshost.c) so the
     * guest's gs:[0x58] accesses work on every thread. */
    if (gl_tls_install(tls)) {
        g_gl.tls_index = g_gl.tls_host_index;
        g_gl.tls_data_size = (int)g_gl.tls_block_size;
        if (tls->AddressOfCallBacks) {
            uint64_t cb_rva = tls->AddressOfCallBacks - g_gl.actual_base;
            if (cb_rva + sizeof(uint64_t) <= g_gl.size_of_image) {
                PIMAGE_TLS_CALLBACK* callbacks = (PIMAGE_TLS_CALLBACK*)(image + cb_rva);
                while (callbacks[g_gl.tls_callback_count] && g_gl.tls_callback_count < 64)
                    g_gl.tls_callback_count++;
            }
        }
        return 1;
    }
    gl_add_note("implicit TLS: slot lending failed; falling back to a TlsAlloc index "
                "(gs:[0x58] accesses by the guest will not see its data)");

    index = TlsAlloc();
    if (index == TLS_OUT_OF_INDEXES) {
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "TlsAlloc failed");
        return 0;
    }
    g_gl.tls_index = index;

    if (tls->AddressOfIndex) {
        index_rva = tls->AddressOfIndex - g_gl.actual_base;
        if (index_rva + sizeof(uint32_t) <= g_gl.size_of_image) {
            *(uint32_t*)(image + index_rva) = index;
        }
    }

    raw_size = 0;
    if (tls->StartAddressOfRawData && tls->EndAddressOfRawData &&
        tls->EndAddressOfRawData > tls->StartAddressOfRawData) {
        raw_size = (size_t)(tls->EndAddressOfRawData - tls->StartAddressOfRawData);
    }
    total_size = raw_size + (size_t)tls->SizeOfZeroFill;
    g_gl.tls_data_size = (int)total_size;
    if (total_size) {
        block = (uint8_t*)calloc(1, total_size);
        if (block) {
            if (raw_size) {
                start_rva = tls->StartAddressOfRawData - g_gl.actual_base;
                if (start_rva + raw_size <= g_gl.size_of_image) {
                    memcpy(block, image + start_rva, raw_size);
                }
            }
            TlsSetValue(index, block);
        }
    }

    if (tls->AddressOfCallBacks) {
        uint64_t cb_rva = tls->AddressOfCallBacks - g_gl.actual_base;
        if (cb_rva + sizeof(uint64_t) <= g_gl.size_of_image) {
            PIMAGE_TLS_CALLBACK* callbacks =
                (PIMAGE_TLS_CALLBACK*)(image + cb_rva);
            while (callbacks[g_gl.tls_callback_count] &&
                   g_gl.tls_callback_count < 64) {
                g_gl.tls_callback_count++;
            }
        }
    }
    return 1;
}

int gl_run_tls_callbacks(void)
{
    IMAGE_NT_HEADERS64* nt = (IMAGE_NT_HEADERS64*)
        (g_gl.file + ((IMAGE_DOS_HEADER*)g_gl.file)->e_lfanew);
    IMAGE_DATA_DIRECTORY dir =
        nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_TLS];
    uint8_t* image = (uint8_t*)(uintptr_t)g_gl.actual_base;
    char evidence[320];

    if (dir.VirtualAddress && g_gl.tls_present) {
        IMAGE_TLS_DIRECTORY64* tls = (IMAGE_TLS_DIRECTORY64*)(image + dir.VirtualAddress);
        if (tls->AddressOfCallBacks) {
            uint64_t cb_rva = tls->AddressOfCallBacks - g_gl.actual_base;
            if (cb_rva + sizeof(uint64_t) <= g_gl.size_of_image) {
                PIMAGE_TLS_CALLBACK* callbacks =
                    (PIMAGE_TLS_CALLBACK*)(image + cb_rva);
                int i;
                for (i = 0; i < g_gl.tls_callback_count; i++) {
                    callbacks[i]((PVOID)(uintptr_t)g_gl.actual_base,
                                 DLL_PROCESS_ATTACH, NULL);
                    g_gl.tls_callbacks_run++;
                }
            }
        }
        snprintf(evidence, sizeof(evidence),
                 "TLS index %lu, %d byte(s) of TLS data, %d/%d callback(s) run",
                 (unsigned long)g_gl.tls_index, g_gl.tls_data_size,
                 g_gl.tls_callbacks_run, g_gl.tls_callback_count);
    } else {
        snprintf(evidence, sizeof(evidence), "no TLS directory");
    }
    gl_mark_stage(GL_STAGE_TLS, evidence);
    return 1;
}

/* ---- .pdata ---------------------------------------------------------- */

int gl_register_pdata_for(uint64_t base, uint32_t size_of_image,
                          uint32_t dir_rva, uint32_t dir_size,
                          int* count, int* registered)
{
    *count = 0;
    *registered = 0;
    if (!dir_rva || dir_size < sizeof(IMAGE_RUNTIME_FUNCTION_ENTRY)) return 1;
    *count = (int)(dir_size / sizeof(IMAGE_RUNTIME_FUNCTION_ENTRY));
    if (RtlAddFunctionTable(
            (PRUNTIME_FUNCTION)((uint8_t*)(uintptr_t)base + dir_rva),
            (DWORD)*count, (DWORD64)base)) {
        *registered = 1;
    }
    return 1;
}

int gl_register_pdata(void)
{
    IMAGE_NT_HEADERS64* nt = (IMAGE_NT_HEADERS64*)
        (g_gl.file + ((IMAGE_DOS_HEADER*)g_gl.file)->e_lfanew);
    IMAGE_DATA_DIRECTORY dir =
        nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXCEPTION];

    g_gl.pdata_count = 0;
    g_gl.pdata_registered = 0;
    if (!dir.VirtualAddress || dir.Size < sizeof(IMAGE_RUNTIME_FUNCTION_ENTRY)) {
        return 1;
    }
    gl_register_pdata_for(g_gl.actual_base, g_gl.size_of_image,
                          dir.VirtualAddress, dir.Size,
                          &g_gl.pdata_count, &g_gl.pdata_registered);
    if (!g_gl.pdata_registered) {
        gl_add_note("RtlAddFunctionTable failed; SEH/C++ unwinding may not work");
    }
    return 1;
}

/* ---- companion DLLs -------------------------------------------------- */

int gl_source_abi_allowed(void)
{
    /* The ABI gate is absolute for a retail PE: --allow-source-abi is only
     * honoured when the target itself is a self-compiled fixture. */
    return g_gl.opt.allow_source_abi && gl_target_is_fixture();
}

static int name_in_list(const char* const* list, const char* name)
{
    int i;
    for (i = 0; list[i]; i++) if (ci_equal(list[i], name)) return 1;
    return 0;
}

static void module_base_ext(const char* module, char* out, size_t len)
{
    const char* b = module;
    const char* p;
    for (p = module; *p; p++) if (*p == '\\' || *p == '/') b = p + 1;
    strncpy(out, b, len - 1);
    out[len - 1] = '\0';
    if (!strchr(out, '.') && strlen(out) + 4 < len) strcat(out, ".dll");
}

static int companion_forbidden(const char* module, char* why, size_t whylen)
{
    int reason = 0;
    if (is_boundary_module(module)) {
        snprintf(why, whylen, "refused: %s is a policy boundary module", module);
        return 1;
    }
    if (gl_module_denied(module, &reason)) {
        snprintf(why, whylen, "refused: %s is denied by %s", module,
                 reason == GL_REASON_DENY_NETWORK ? "--deny-network"
                                                  : "--deny-module");
        return 1;
    }
    if (name_in_list(gl_console_only_modules, module) ||
        name_in_list(gl_console_unless_hosted_modules, module)) {
        snprintf(why, whylen,
                 "refused: %s is a console-only module; it is never mapped as "
                 "a companion DLL", module);
        return 1;
    }
    if (name_in_list(gl_provider_modules, module)) {
        snprintf(why, whylen, "refused: %s is served by the gdk-host provider",
                 module);
        return 1;
    }
    if (is_host_native_module(module)) {
        snprintf(why, whylen,
                 "refused: %s is a host-native module name; a file beside the "
                 "guest may not shadow it", module);
        return 1;
    }
    if (ci_equal(module, g_gl.target_name)) {
        snprintf(why, whylen, "refused: %s is the guest image itself", module);
        return 1;
    }
    return 0;
}

static int find_companion_file(const char* module, char* out, size_t outlen,
                               char* why, size_t whylen)
{
    char base[160];
    char target_dir[MAX_PATH];
    char candidate[MAX_PATH * 2];
    const char* slash;
    int i;

    module_base_ext(module, base, sizeof base);
    if (!strchr(base, '.')) {
        snprintf(why, whylen, "refused: %s has no file extension", module);
        return 0;
    }
    if (strstr(base, "..") || strchr(base, '\\') || strchr(base, '/')) {
        snprintf(why, whylen, "refused: %s is not a plain DLL name", module);
        return 0;
    }

    strncpy(target_dir, g_gl.target_path, sizeof target_dir - 1);
    target_dir[sizeof target_dir - 1] = '\0';
    slash = strrchr(target_dir, '\\');
    if (!slash) slash = strrchr(target_dir, '/');
    if (!slash) {
        snprintf(why, whylen, "cannot determine the guest directory");
        return 0;
    }
    target_dir[slash - target_dir] = '\0';

    for (i = -1; i < g_gl.opt.search_path_count; i++) {
        const char* dir = (i < 0) ? target_dir : g_gl.opt.search_paths[i];
        char full[MAX_PATH];
        if (!dir || !dir[0]) continue;
        if (GetFullPathNameA(dir, (DWORD)sizeof(full), full, NULL)) dir = full;
        _snprintf(candidate, sizeof(candidate) - 1, "%s\\%s", dir, base);
        candidate[sizeof(candidate) - 1] = '\0';
        if (GetFileAttributesA(candidate) == INVALID_FILE_ATTRIBUTES) continue;
        if (gl_path_in_package(candidate)) {
            snprintf(why, whylen,
                     "refused: %s resolves inside the retail package tree",
                     candidate);
            return 0;
        }
        strncpy(out, candidate, outlen - 1);
        out[outlen - 1] = '\0';
        return 1;
    }
    snprintf(why, whylen,
             "no companion DLL %s in the guest directory or an allowed search path",
             base);
    return 0;
}

int gl_companion_file_exists(const char* module, char* out, size_t outlen)
{
    char why[192];
    char base[160];
    if (!g_gl.opt.companion_dlls || !module || !module[0]) return 0;
    module_base_ext(module, base, sizeof base);
    if (companion_forbidden(base, why, sizeof why)) return 0;
    return find_companion_file(base, out, outlen, why, sizeof why);
}

int gl_companion_map_and_bind(const char* module, char* why, size_t whylen)
{
    gl_companion* c;
    char path[MAX_PATH * 2];
    char base[160];
    char err[192];
    gl_bind_image view;
    IMAGE_NT_HEADERS64* nt;
    IMAGE_DATA_DIRECTORY tls_dir, pdata_dir;
    typedef BOOL (WINAPI *dll_entry)(HINSTANCE, DWORD, LPVOID);

    why[0] = '\0';
    {
        gl_companion* existing = gl_companion_by_name(module);
        if (existing) return existing->mapped ? 1 : 0;
    }
    if (companion_forbidden(module, why, whylen)) {
        g_gl.companion_refusals++;
        gl_add_note("companion refused: %s", why);
        return 0;
    }
    if (g_gl.companion_count >= GL_MAX_MODULES) {
        snprintf(why, whylen, "refused: companion module table is full (%d)",
                 GL_MAX_MODULES);
        g_gl.companion_refusals++;
        gl_add_note("companion refused: %s", why);
        return 0;
    }
    if (g_gl.companion_depth >= 8) {
        snprintf(why, whylen,
                 "refused: companion import recursion exceeds 8 levels at %s",
                 module);
        g_gl.companion_refusals++;
        gl_add_note("companion refused: %s", why);
        return 0;
    }
    if (!find_companion_file(module, path, sizeof path, why, whylen)) {
        g_gl.companion_refusals++;
        gl_add_note("companion refused: %s", why);
        return 0;
    }

    c = &g_gl.companions[g_gl.companion_count];
    memset(c, 0, sizeof *c);
    c->tls_slot = -1;
    module_base_ext(module, base, sizeof base);
    if (!gl_map_companion_file(path, c, err, sizeof err)) {
        snprintf(why, whylen, "refused: %s: %s", path, err);
        g_gl.companion_refusals++;
        gl_add_note("companion refused: %s", why);
        return 0;
    }
    strncpy(c->name, base, sizeof(c->name) - 1);
    strncpy(c->path, path, sizeof(c->path) - 1);
    /* Register before binding so an import cycle resolves to this base. */
    g_gl.companion_count++;
    g_gl.companion_depth++;

    view.image = (uint8_t*)(uintptr_t)c->base;
    view.file = c->file;
    view.size_of_image = c->size_of_image;
    view.actual_base = c->base;
    view.preferred_base = c->preferred_base;
    view.name = c->name;
    view.is_companion = 1;
    if (!gl_bind_imports_for(&view)) {
        snprintf(why, whylen, "refused: %s: import binding failed", path);
        goto fail;
    }
    if (!gl_protect_companion(c, err, sizeof err)) {
        snprintf(why, whylen, "refused: %s: %s", path, err);
        goto fail;
    }

    nt = (IMAGE_NT_HEADERS64*)
        (c->file + ((IMAGE_DOS_HEADER*)c->file)->e_lfanew);
    pdata_dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_EXCEPTION];
    gl_register_pdata_for(c->base, c->size_of_image, pdata_dir.VirtualAddress,
                          pdata_dir.Size, &c->pdata_count,
                          &c->pdata_registered);

    tls_dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_TLS];
    if (tls_dir.VirtualAddress && tls_dir.Size) {
        c->tls_present = 1;
        if (!gl_tls_companion_slot(c)) {
            snprintf(why, whylen,
                     "refused: %s has a TLS directory but no TLS slot is "
                     "available (slot pool exhausted or carrier DLL missing)",
                     path);
            goto fail;
        }
        c->tls_callbacks_run = gl_tls_companion_callbacks(c, DLL_PROCESS_ATTACH);
    }

    if (c->entry_rva) {
        dll_entry entry = (dll_entry)(uintptr_t)(c->base + c->entry_rva);
        c->dllmain_called = 1;
        c->dllmain_ok = entry((HINSTANCE)(uintptr_t)c->base,
                              DLL_PROCESS_ATTACH, NULL) ? 1 : 0;
        if (!c->dllmain_ok) {
            snprintf(why, whylen, "refused: %s: DllMain returned FALSE", path);
            goto fail;
        }
    }
    g_gl.companion_depth--;
    gl_add_note("companion mapped: %s at 0x%llX (%d import(s), %d .pdata, "
                "TLS %s)", c->name, (unsigned long long)c->base,
                c->import_count, c->pdata_count,
                c->tls_present ? "slot lent" : "absent");
    return 1;

fail:
    g_gl.companion_depth--;
    strncpy(c->refused, why, sizeof(c->refused) - 1);
    g_gl.companion_refusals++;
    gl_add_note("companion refused: %s", why);
    gl_unmap_companion(c);
    return 0;
}

int gl_companion_resolve(const char* module, const char* symbol, int ordinal,
                         void** out, int* forwarded, char* chain,
                         size_t chain_len)
{
    gl_companion* c;
    char why[320];
    char base[160];
    if (!g_gl.opt.companion_dlls || !module || !module[0]) return 0;
    module_base_ext(module, base, sizeof base);
    if (companion_forbidden(base, why, sizeof why)) return 0;
    c = gl_companion_by_name(base);
    if (!c) {
        char path[MAX_PATH * 2];
        /* Only map when a DLL of that name is actually beside the guest (or in
         * an allowed search path); an uncatalogued import stays a trap. */
        if (!gl_companion_file_exists(base, path, sizeof path)) return 0;
        if (!gl_companion_map_and_bind(base, why, sizeof why)) return 0;
        c = gl_companion_by_name(base);
    }
    if (!c || !c->mapped || !c->base) return 0;
    *forwarded = 0;
    if (!resolve_export_in((HMODULE)(uintptr_t)c->base, symbol, ordinal, out,
                           forwarded, chain, chain_len, 0)) {
        gl_add_note("companion %s does not export %s", c->name,
                    symbol && symbol[0] ? symbol : "(by ordinal)");
        return 0;
    }
    return 1;
}

int gl_companion_teardown(void)
{
    typedef BOOL (WINAPI *dll_entry)(HINSTANCE, DWORD, LPVOID);
    int i;
    for (i = g_gl.companion_count - 1; i >= 0; i--) {
        gl_companion* c = &g_gl.companions[i];
        if (!c->mapped) continue;
        if (c->tls_present) gl_tls_companion_callbacks(c, DLL_PROCESS_DETACH);
        if (c->dllmain_called && c->dllmain_ok && c->entry_rva) {
            dll_entry entry = (dll_entry)(uintptr_t)(c->base + c->entry_rva);
            entry((HINSTANCE)(uintptr_t)c->base, DLL_PROCESS_DETACH, NULL);
        }
        gl_unmap_companion(c);
    }
    return 1;
}
