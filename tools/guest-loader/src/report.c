/* report.c -- run.json plus a readable summary.md.
 *
 * The JSON is the machine record the test harness asserts against.  It has
 * one timestamp (run.timestamp_utc) and is otherwise a deterministic function
 * of the target and the options.  Nothing is uploaded or copied.
 */
#include "gl.h"

#include <stdarg.h>
#include <string.h>

#define GL_MAX_REPORT_IMPORTS 4096
#define GL_MAX_REPORT_CALLS   4096

static char g_out_dir[MAX_PATH];

void gl_add_note(const char* fmt, ...)
{
    va_list ap;
    if (g_gl.note_count >= (int)(sizeof(g_gl.notes) / sizeof(g_gl.notes[0]))) return;
    va_start(ap, fmt);
    vsnprintf(g_gl.notes[g_gl.note_count],
              sizeof(g_gl.notes[g_gl.note_count]), fmt, ap);
    va_end(ap);
    g_gl.note_count++;
}

static int make_dirs(const char* path)
{
    char tmp[MAX_PATH];
    size_t i;
    size_t len = strlen(path);
    if (len == 0 || len >= sizeof(tmp)) return 0;
    memcpy(tmp, path, len + 1);
    for (i = 3; i < len; i++) {
        if (tmp[i] == '\\' || tmp[i] == '/') {
            char saved = tmp[i];
            tmp[i] = '\0';
            if (!CreateDirectoryA(tmp, NULL) &&
                GetLastError() != ERROR_ALREADY_EXISTS) {
                tmp[i] = saved;
                return 0;
            }
            tmp[i] = saved;
        }
    }
    if (!CreateDirectoryA(tmp, NULL) && GetLastError() != ERROR_ALREADY_EXISTS)
        return 0;
    return 1;
}

static void pick_out_dir(void)
{
    if (g_gl.opt.report_dir && g_gl.opt.report_dir[0]) {
        strncpy(g_out_dir, g_gl.opt.report_dir, sizeof(g_out_dir) - 1);
        g_out_dir[sizeof(g_out_dir) - 1] = '\0';
        return;
    }
    {
        char stem[MAX_PATH];
        char* dot;
        strncpy(stem, g_gl.target_name, sizeof(stem) - 1);
        stem[sizeof(stem) - 1] = '\0';
        dot = strrchr(stem, '.');
        if (dot) *dot = '\0';
        _snprintf(g_out_dir, sizeof(g_out_dir) - 1, "out\\%s", stem);
        g_out_dir[sizeof(g_out_dir) - 1] = '\0';
    }
}

static void json_string(FILE* f, const char* text)
{
    const unsigned char* p = (const unsigned char*)(text ? text : "");
    fputc('"', f);
    while (*p) {
        unsigned char c = *p++;
        switch (c) {
        case '"':  fputs("\\\"", f); break;
        case '\\': fputs("\\\\", f); break;
        case '\b': fputs("\\b", f); break;
        case '\f': fputs("\\f", f); break;
        case '\n': fputs("\\n", f); break;
        case '\r': fputs("\\r", f); break;
        case '\t': fputs("\\t", f); break;
        default:
            if (c < 0x20 || c >= 0x7F) fprintf(f, "\\u%04X", (unsigned)c);
            else fputc(c, f);
            break;
        }
    }
    fputc('"', f);
}

static const char* binding_name(int binding)
{
    switch (binding) {
    case GL_BIND_HOST_NATIVE: return "host_native";
    case GL_BIND_HOSTED:      return "hosted";
    case GL_BIND_BOUNDARY:    return "boundary";
    case GL_BIND_TRAP:        return "trap";
    case GL_BIND_FIXTURE:     return "fixture_module";
    case GL_BIND_EXIT:        return "exit_hook";
    case GL_BIND_LOADER_HOOK: return "loader_hook";
    case GL_BIND_REFUSAL:     return "refusal";
    case GL_BIND_DATA:        return "data";
    case GL_BIND_COMPANION:   return "companion";
    case GL_BIND_ABI_REFUSED: return "abi_refused";
    default:                  return "none";
    }
}

static const char* failure_name(int kind)
{
    switch (kind) {
    case GL_FAIL_BOUNDARY:  return "boundary_reached";
    case GL_FAIL_UNBOUND:   return "unbound_import";
    case GL_FAIL_ABI:       return "abi_refused";
    case GL_FAIL_EXCEPTION: return "unhandled_exception";
    case GL_FAIL_LOAD:      return "load_error";
    case GL_FAIL_RELOC:     return "relocation_error";
    case GL_FAIL_TLS:       return "tls_error";
    case GL_FAIL_GUARD:     return "refused_by_guard";
    default:                return "none";
    }
}

static const char* protection_name(uint32_t prot)
{
    switch (prot) {
    case PAGE_READONLY:          return "R";
    case PAGE_READWRITE:         return "RW";
    case PAGE_EXECUTE:           return "X";
    case PAGE_EXECUTE_READ:      return "RX";
    case PAGE_EXECUTE_READWRITE: return "RWX";
    case PAGE_NOACCESS:          return "none";
    default:                     return "other";
    }
}

static void timestamp(char* out, size_t len)
{
    SYSTEMTIME st;
    GetSystemTime(&st);
    snprintf(out, len, "%04u-%02u-%02uT%02u:%02u:%02uZ",
             (unsigned)st.wYear, (unsigned)st.wMonth, (unsigned)st.wDay,
             (unsigned)st.wHour, (unsigned)st.wMinute, (unsigned)st.wSecond);
}

static void environment_string(char* out, size_t len)
{
    typedef LONG (WINAPI *rtl_get_version_fn)(void*);
    typedef struct {
        ULONG dwOSVersionInfoSize;
        ULONG dwMajorVersion;
        ULONG dwMinorVersion;
        ULONG dwBuildNumber;
        ULONG dwPlatformId;
        WCHAR szCSDVersion[128];
    } os_version_info;
    HMODULE ntdll = GetModuleHandleA("ntdll.dll");
    rtl_get_version_fn fn = ntdll
        ? (rtl_get_version_fn)(void*)GetProcAddress(ntdll, "RtlGetVersion") : NULL;
    os_version_info info;
    memset(&info, 0, sizeof(info));
    info.dwOSVersionInfoSize = (ULONG)sizeof(info);
    if (fn && fn(&info) == 0) {
        snprintf(out, len, "Windows %lu.%lu.%lu",
                 (unsigned long)info.dwMajorVersion,
                 (unsigned long)info.dwMinorVersion,
                 (unsigned long)info.dwBuildNumber);
    } else {
        snprintf(out, len, "Windows (version unknown)");
    }
}

static void write_json(void)
{
    char path[MAX_PATH];
    char stamp[40];
    char os[96];
    FILE* f;
    int i;

    _snprintf(path, sizeof(path) - 1, "%s\\run.json", g_out_dir);
    path[sizeof(path) - 1] = '\0';
    f = fopen(path, "wb");
    if (!f) return;
    timestamp(stamp, sizeof(stamp));
    environment_string(os, sizeof(os));

    fputs("{\n", f);
    fputs("  \"schema\": ", f); json_string(f, GL_SCHEMA); fputs(",\n", f);
    fputs("  \"tool\": {\"name\": ", f); json_string(f, GL_TOOL_NAME);
    fputs(", \"version\": ", f); json_string(f, GL_TOOL_VERSION); fputs("},\n", f);
    fputs("  \"run\": {\"timestamp_utc\": ", f); json_string(f, stamp);
    fputs(", \"command\": \"run\", \"mode\": \"run\"},\n", f);

    fputs("  \"target\": {\n", f);
    fputs("    \"path\": ", f); json_string(f, g_gl.target_path); fputs(",\n", f);
    fputs("    \"name\": ", f); json_string(f, g_gl.target_name); fputs(",\n", f);
    fprintf(f, "    \"size\": %llu,\n", (unsigned long long)g_gl.file_size);
    fputs("    \"sha256\": \"", f);
    for (i = 0; i < 32; i++) fprintf(f, "%02x", g_gl.sha256[i]);
    fputs("\",\n", f);
    fprintf(f, "    \"preferred_base\": \"0x%llX\",\n",
            (unsigned long long)g_gl.preferred_base);
    fprintf(f, "    \"actual_base\": \"0x%llX\",\n",
            (unsigned long long)g_gl.actual_base);
    fprintf(f, "    \"rebased\": %s,\n", g_gl.rebased ? "true" : "false");
    fprintf(f, "    \"is_dll\": %s,\n", g_gl.is_dll ? "true" : "false");
    fprintf(f, "    \"subsystem\": %u,\n", (unsigned)g_gl.subsystem);
    fprintf(f, "    \"entry_point_rva\": \"0x%X\",\n", (unsigned)g_gl.entry_rva);
    fprintf(f, "    \"size_of_image\": %u\n", (unsigned)g_gl.size_of_image);
    fputs("  },\n", f);

    fputs("  \"options\": {\"content_root\": ", f);
    json_string(f, g_gl.opt.content_root ? g_gl.opt.content_root : "");
    fputs(", \"proxy\": ", f); json_string(f, g_gl.proxy_path);
    fputs(", \"proxy_loaded\": ", f);
    fputs(g_gl.proxy_loaded ? "true" : "false", f);
    fputs(", \"content_root_set\": ", f);
    fputs(g_gl.content_root_set ? "true" : "false", f);
    fprintf(f, ", \"deny_network\": %s, \"deny_modules\": [",
            g_gl.opt.deny_network ? "true" : "false");
    for (i = 0; i < g_gl.opt.deny_count; i++) {
        if (i) fputs(", ", f);
        json_string(f, g_gl.opt.deny[i]);
    }
    fprintf(f, "], \"allow_source_abi\": %s, \"source_abi_allowed\": %s, "
               "\"companion_dlls\": %s, \"search_paths\": [",
            g_gl.opt.allow_source_abi ? "true" : "false",
            g_gl.source_abi_allowed ? "true" : "false",
            g_gl.opt.companion_dlls ? "true" : "false");
    for (i = 0; i < g_gl.opt.search_path_count; i++) {
        if (i) fputs(", ", f);
        json_string(f, g_gl.opt.search_paths[i]);
    }
    fputs("], \"drive_map\": [", f);
    for (i = 0; i < g_gl.opt.drive_count && i < GL_MAX_DRIVES; i++) {
        char letter[2];
        letter[0] = g_gl.opt.drives[i].letter;
        letter[1] = '\0';
        if (i) fputs(", ", f);
        fputs("{\"letter\": ", f); json_string(f, letter);
        fputs(", \"path\": ", f); json_string(f, g_gl.drive_dirs[i]);
        fputs("}", f);
    }
    fprintf(f, "], \"drive_map_active\": %s, \"dred\": %s, \"trace_path\": ",
            g_gl.drive_map_active ? "true" : "false",
            g_gl.opt.dred ? "true" : "false");
    json_string(f, g_gl.trace_path);
    fputs(", \"pso_dump_dir\": ", f);
    json_string(f, g_gl.pso_dump_dir);
    fputs("},\n", f);

    /* Instrumentation forwarded to the proxy through the environment before
     * the proxy DLL was loaded.  Records what was requested and what actually
     * reached the process environment. */
    fputs("  \"instrumentation\": {\n", f);
    fprintf(f, "    \"dred\": {\"requested\": %s, \"forwarded\": %s, "
               "\"env\": \"PXB_ENABLE_DRED\"},\n",
            g_gl.opt.dred ? "true" : "false",
            g_gl.dred_forwarded ? "true" : "false");
    fprintf(f, "    \"trace\": {\"requested\": %s, \"forwarded\": %s, "
               "\"env\": \"RUNTIME_TRACE_PATH\", \"path\": ",
            g_gl.opt.trace_path ? "true" : "false",
            g_gl.trace_forwarded ? "true" : "false");
    json_string(f, g_gl.trace_path);
    fputs("},\n", f);
    fprintf(f, "    \"pso_dump\": {\"requested\": %s, \"forwarded\": %s, "
               "\"env\": [\"DEVICEX_DUMP_DIR\", \"PSOX_DUMP_DIR\"], \"dir\": ",
            g_gl.opt.pso_dump_dir ? "true" : "false",
            g_gl.pso_dump_forwarded ? "true" : "false");
    json_string(f, g_gl.pso_dump_dir);
    fputs("}\n", f);
    fputs("  },\n", f);

    fputs("  \"environment\": {\"os\": ", f); json_string(f, os);
    fputs(", \"arch\": \"x64\"},\n", f);

    fputs("  \"stages\": [\n", f);
    for (i = 0; i < GL_STAGE_COUNT; i++) {
        int reached = (g_gl.stage_mask & (1 << i)) != 0;
        fputs("    {\"name\": ", f); json_string(f, gl_stage_name(i));
        fprintf(f, ", \"status\": \"%s\", \"evidence\": ", reached ? "reached" : "not_reached");
        json_string(f, g_gl.stage_evidence[i]);
        fputs("}", f);
        fputs(i + 1 < GL_STAGE_COUNT ? ",\n" : "\n", f);
    }
    fputs("  ],\n", f);

    fputs("  \"furthest_stage\": ", f);
    json_string(f, gl_stage_name(g_gl.furthest_stage));
    fputs(",\n", f);

    fputs("  \"first_failure\": {", f);
    fputs("\"kind\": ", f); json_string(f, failure_name(g_gl.fail_kind));
    fputs(", \"stage\": ", f);
    json_string(f, gl_stage_name(g_gl.furthest_stage));
    fputs(", \"module\": ", f); json_string(f, g_gl.fail_module);
    fputs(", \"symbol\": ", f); json_string(f, g_gl.fail_symbol);
    if (g_gl.fail_caller_rva == 0xFFFFFFFFu) {
        fputs(", \"caller_rva\": null", f);
    } else {
        fprintf(f, ", \"caller_rva\": \"0x%X\"", (unsigned)g_gl.fail_caller_rva);
    }
    fprintf(f, ", \"arg0\": \"0x%llX\"", (unsigned long long)g_gl.fail_arg0);
    fputs(", \"message\": ", f); json_string(f, g_gl.fail_message);
    fputs("},\n", f);

    {
        int host_native = 0, hosted = 0, boundary = 0, trap = 0;
        int exit_hooks = 0, loader_hooks = 0, fixture = 0, refusal = 0, data = 0;
        int companion = 0, abi_refused = 0;
        for (i = 0; i < g_gl.import_count; i++) {
            switch (g_gl.imports[i].binding) {
            case GL_BIND_HOST_NATIVE: host_native++; break;
            case GL_BIND_HOSTED: hosted++; break;
            case GL_BIND_BOUNDARY: boundary++; break;
            case GL_BIND_EXIT: exit_hooks++; break;
            case GL_BIND_LOADER_HOOK: loader_hooks++; break;
            case GL_BIND_FIXTURE: fixture++; break;
            case GL_BIND_REFUSAL: refusal++; break;
            case GL_BIND_DATA: data++; break;
            case GL_BIND_COMPANION: companion++; break;
            case GL_BIND_ABI_REFUSED: abi_refused++; break;
            default: trap++; break;
            }
        }
        fprintf(f, "  \"bindings\": {\"host_native\": %d, \"hosted\": %d, "
                   "\"boundary\": %d, \"trap\": %d, \"exit_hooks\": %d, "
                   "\"loader_hooks\": %d, \"fixture_modules\": %d, "
                   "\"refusal\": %d, \"data\": %d, \"companion\": %d, "
                   "\"abi_refused\": %d, \"total\": %d},\n",
                host_native, hosted, boundary, trap, exit_hooks, loader_hooks,
                fixture, refusal, data, companion, abi_refused,
                g_gl.import_count);
    }

    fputs("  \"imports\": [\n", f);
    for (i = 0; i < g_gl.import_count && i < GL_MAX_REPORT_IMPORTS; i++) {
        const gl_import_rec* r = &g_gl.imports[i];
        fputs("    {\"module\": ", f); json_string(f, r->module);
        fputs(", \"symbol\": ", f); json_string(f, r->symbol);
        fputs(", \"image\": ", f); json_string(f, r->image);
        fputs(", \"abi\": ", f); json_string(f, r->abi);
        fprintf(f, ", \"ordinal\": %d, \"kind\": \"%s\"",
                r->ordinal, r->kind ? "delay" : "import");
        fputs(", \"binding\": ", f); json_string(f, binding_name(r->binding));
        fprintf(f, ", \"resolved\": %s, \"forwarded\": %s",
                r->resolved ? "true" : "false",
                r->forwarded ? "true" : "false");
        fputs(", \"api\": ", f); json_string(f, r->api);
        fputs(", \"forward_chain\": ", f); json_string(f, r->forward_chain);
        fputs(", \"stage\": ", f);
        if (r->stage >= 0) json_string(f, gl_stage_name(r->stage)); else fputs("null", f);
        fprintf(f, ", \"iat_rva\": \"0x%X\"", (unsigned)r->iat_rva);
        fprintf(f, ", \"calls\": %ld",
                r->stub ? (long)((gl_stub_data*)r->stub)->calls : 0L);
        fputs(", \"note\": ", f); json_string(f, r->note);
        fputs("}", f);
        fputs(i + 1 < g_gl.import_count && i + 1 < GL_MAX_REPORT_IMPORTS ? ",\n" : "\n", f);
    }
    fputs("  ],\n", f);

    fputs("  \"calls\": [\n", f);
    for (i = 0; i < g_gl.call_count && i < GL_MAX_REPORT_CALLS; i++) {
        const gl_call_rec* c = &g_gl.calls[i];
        int k;
        fputs("    {\"module\": ", f); json_string(f, c->module);
        fputs(", \"symbol\": ", f); json_string(f, c->symbol);
        fprintf(f, ", \"binding\": \"%s\"", binding_name(c->binding));
        if (c->caller_rva == 0xFFFFFFFFu) fputs(", \"caller_rva\": null", f);
        else fprintf(f, ", \"caller_rva\": \"0x%X\"", (unsigned)c->caller_rva);
        fputs(", \"args\": [", f);
        for (k = 0; k < c->nargs; k++) {
            fprintf(f, "\"0x%llX\"%s", (unsigned long long)c->args[k],
                    k + 1 < c->nargs ? ", " : "");
        }
        fputs("]}", f);
        fputs(i + 1 < g_gl.call_count && i + 1 < GL_MAX_REPORT_CALLS ? ",\n" : "\n", f);
    }
    fputs("  ],\n", f);
    fprintf(f, "  \"calls_truncated\": %s,\n", g_gl.calls_truncated ? "true" : "false");

    fputs("  \"dynamic_loads\": [\n", f);
    for (i = 0; i < g_gl.dyn_count; i++) {
        const gl_dyn_rec* d = &g_gl.dyn[i];
        fputs("    {\"api\": ", f); json_string(f, d->api);
        fputs(", \"module\": ", f); json_string(f, d->module);
        fputs(", \"symbol\": ", f); json_string(f, d->symbol);
        fputs(", \"decision\": ", f); json_string(f, d->decision);
        fputs(", \"detail\": ", f); json_string(f, d->detail);
        fprintf(f, ", \"result\": \"0x%llX\", \"error\": %u, \"count\": %u",
                (unsigned long long)d->result, d->error, d->count);
        if (d->caller_rva == 0xFFFFFFFFu) fputs(", \"caller_rva\": null}", f);
        else fprintf(f, ", \"caller_rva\": \"0x%llX\"}", (unsigned long long)d->caller_rva);
        fputs(i + 1 < g_gl.dyn_count ? ",\n" : "\n", f);
    }
    fputs("  ],\n", f);
    fprintf(f, "  \"dynamic_loads_truncated\": %s,\n", g_gl.dyn_truncated ? "true" : "false");
    fprintf(f, "  \"provider\": {\"token\": \"0x%llX\", \"loaded\": %s},\n",
            (unsigned long long)(uintptr_t)g_gl.provider_token,
            g_gl.provider_loaded ? "true" : "false");

    fputs("  \"standin_log\": [\n", f);
    for (i = 0; i < g_gl.standin_count; i++) {
        fprintf(f, "    {\"count\": %d, \"line\": ", gl_standin_count_at(i));
        json_string(f, g_gl.standin[i]);
        fputs("}", f);
        fputs(i + 1 < g_gl.standin_count ? ",\n" : "\n", f);
    }
    fputs("  ],\n", f);
    fprintf(f, "  \"standin_log_truncated\": %s,\n",
            g_gl.standin_truncated ? "true" : "false");

    fputs("  \"exceptions\": [\n", f);
    for (i = 0; i < g_gl.exception_count; i++) {
        const gl_exception_rec* e = &g_gl.exceptions[i];
        fprintf(f, "    {\"code\": \"0x%08lX\", \"chance\": %d",
                (unsigned long)e->code, e->chance);
        if (e->address_rva == 0xFFFFFFFFu) fputs(", \"address_rva\": null", f);
        else fprintf(f, ", \"address_rva\": \"0x%X\"", (unsigned)e->address_rva);
        fprintf(f, ", \"handled_by_guest\": %s}",
                e->handled_by_guest ? "true" : "false");
        fputs(i + 1 < g_gl.exception_count ? ",\n" : "\n", f);
    }
    fputs("  ],\n", f);

    fprintf(f, "  \"relocations\": {\"applied\": %d, \"blocks\": %d, "
               "\"rebased\": %s},\n",
            g_gl.reloc_count, g_gl.reloc_blocks,
            g_gl.rebased ? "true" : "false");
    fprintf(f, "  \"tls\": {\"present\": %s, \"index\": %lu, "
               "\"data_size\": %d, \"callbacks\": %d, \"callbacks_run\": %d, "
               "\"implicit_slot_lent\": %s, \"threads_patched\": %d, "
               "\"host_reserve\": %llu, \"host_alignment\": %d},\n",
            g_gl.tls_present ? "true" : "false",
            (unsigned long)g_gl.tls_index, g_gl.tls_data_size,
            g_gl.tls_callback_count, g_gl.tls_callbacks_run,
            g_gl.tls_hijacked ? "true" : "false", g_gl.tls_threads_patched,
            (unsigned long long)g_gl.tls_host_reserve,
            g_gl.tls_host_alignment);
    fprintf(f, "  \"pdata\": {\"count\": %d, \"registered\": %s},\n",
            g_gl.pdata_count, g_gl.pdata_registered ? "true" : "false");
    fprintf(f, "  \"delay\": {\"descriptors\": %d, \"imports\": %d},\n",
            g_gl.delay_descriptor_count, g_gl.delay_import_count);
    fprintf(f, "  \"abi_gate\": {\"refused\": %d, \"source_abi_allowed\": %s},\n",
            g_gl.abi_refused, g_gl.source_abi_allowed ? "true" : "false");
    fputs("  \"companions\": [\n", f);
    for (i = 0; i < g_gl.companion_count && i < GL_MAX_MODULES; i++) {
        const gl_companion* c = &g_gl.companions[i];
        fputs("    {\"name\": ", f); json_string(f, c->name);
        fputs(", \"path\": ", f); json_string(f, c->path);
        fprintf(f, ", \"mapped\": %s, \"base\": \"0x%llX\", "
                   "\"size_of_image\": %u, \"rebased\": %s",
                c->mapped ? "true" : "false",
                (unsigned long long)c->base, (unsigned)c->size_of_image,
                c->rebased ? "true" : "false");
        fprintf(f, ", \"relocations\": {\"applied\": %d, \"blocks\": %d}",
                c->reloc_count, c->reloc_blocks);
        fprintf(f, ", \"imports\": %d, \"delay_imports\": %d",
                c->import_count, c->delay_import_count);
        fprintf(f, ", \"pdata\": {\"count\": %d, \"registered\": %s}",
                c->pdata_count, c->pdata_registered ? "true" : "false");
        fprintf(f, ", \"tls\": {\"present\": %s, \"index\": %lu, "
                   "\"data_size\": %d, \"callbacks\": %d, \"callbacks_run\": %d, "
                   "\"slot\": %d}",
                c->tls_present ? "true" : "false",
                (unsigned long)c->tls_index, c->tls_data_size,
                c->tls_callback_count, c->tls_callbacks_run, c->tls_slot);
        fprintf(f, ", \"dllmain\": {\"called\": %s, \"ok\": %s}",
                c->dllmain_called ? "true" : "false",
                c->dllmain_ok ? "true" : "false");
        fputs(", \"refused\": ", f); json_string(f, c->refused);
        fputs("}", f);
        fputs(i + 1 < g_gl.companion_count ? ",\n" : "\n", f);
    }
    fputs("  ],\n", f);
    fprintf(f, "  \"companions_refused\": %d,\n", g_gl.companion_refusals);
    fprintf(f, "  \"guest\": {\"returned\": %s, \"exit_code\": %d},\n",
            g_gl.guest_returned ? "true" : "false", g_gl.guest_exit_code);

    fputs("  \"sections\": [\n", f);
    for (i = 0; i < g_gl.section_count; i++) {
        const gl_section_rec* s = &g_gl.sections[i];
        fputs("    {\"name\": ", f); json_string(f, s->name);
        fprintf(f, ", \"rva\": \"0x%X\", \"virtual_size\": %u, \"raw_size\": %u",
                (unsigned)s->rva, (unsigned)s->virtual_size, (unsigned)s->raw_size);
        fprintf(f, ", \"protection\": \"%s\", \"executable\": %s, "
                   "\"writable\": %s, \"readable\": %s}",
                protection_name(s->protection),
                s->executable ? "true" : "false",
                s->writable ? "true" : "false",
                s->readable ? "true" : "false");
        fputs(i + 1 < g_gl.section_count ? ",\n" : "\n", f);
    }
    fputs("  ],\n", f);

    fputs("  \"notes\": [", f);
    for (i = 0; i < g_gl.note_count; i++) {
        if (i) fputs(", ", f);
        json_string(f, g_gl.notes[i]);
    }
    fputs("],\n", f);

    fputs("  \"ground_truth\": {\n", f);
    fprintf(f, "    \"self_compiled_fixtures_only\": %s,\n",
            (strstr(g_gl.target_path, "\\fixtures\\bin\\") ||
             strstr(g_gl.target_path, "/fixtures/bin/")) ? "true" : "false");
    fputs("    \"package_tree_refused\": true,\n", f);
    fputs("    \"network_used\": false,\n", f);
    fputs("    \"no_identity_store_save_emulation\": true,\n", f);
    fputs("    \"statement\": \"A boundary or an unbound import stops the run. "
          "The report names the first failure; it is not a compatibility claim.\"\n", f);
    fputs("  }\n", f);
    fputs("}\n", f);
    fclose(f);
}

static void write_summary(void)
{
    char path[MAX_PATH];
    char stamp[40];
    FILE* f;
    int i;

    _snprintf(path, sizeof(path) - 1, "%s\\summary.md", g_out_dir);
    path[sizeof(path) - 1] = '\0';
    f = fopen(path, "wb");
    if (!f) return;
    timestamp(stamp, sizeof(stamp));

    fprintf(f, "# guest-loader run - `%s`\n\n", g_gl.target_name);
    fprintf(f, "| field | value |\n|---|---|\n");
    fprintf(f, "| target | `%s` |\n", g_gl.target_path);
    fprintf(f, "| size | %llu bytes |\n", (unsigned long long)g_gl.file_size);
    fprintf(f, "| preferred / actual base | `0x%llX` / `0x%llX` |\n",
            (unsigned long long)g_gl.preferred_base,
            (unsigned long long)g_gl.actual_base);
    fprintf(f, "| rebased | %s |\n", g_gl.rebased ? "yes" : "no");
    fprintf(f, "| furthest stage | **%s** |\n", gl_stage_name(g_gl.furthest_stage));
    fprintf(f, "| first failure | **%s** |\n", failure_name(g_gl.fail_kind));
    if (g_gl.fail_module[0] || g_gl.fail_symbol[0]) {
        fprintf(f, "| failing import | `%s!%s` |\n", g_gl.fail_module, g_gl.fail_symbol);
    }
    if (g_gl.fail_caller_rva != 0xFFFFFFFFu && g_gl.fail_caller_rva) {
        fprintf(f, "| caller RVA | `0x%X` |\n", (unsigned)g_gl.fail_caller_rva);
    }
    fprintf(f, "| generated (UTC) | %s |\n\n", stamp);

    fprintf(f, "## Stages\n\n| stage | status | evidence |\n|---|---|---|\n");
    for (i = 0; i < GL_STAGE_COUNT; i++) {
        int reached = (g_gl.stage_mask & (1 << i)) != 0;
        fprintf(f, "| %s | %s | %s |\n", gl_stage_name(i),
                reached ? "reached" : "not reached",
                g_gl.stage_evidence[i][0] ? g_gl.stage_evidence[i] : "");
    }
    fprintf(f, "\n## First failure\n\n");
    if (g_gl.fail_kind == GL_FAIL_NONE) {
        fprintf(f, "None. The guest returned with exit code %d.\n",
                g_gl.guest_exit_code);
    } else {
        fprintf(f, "`%s`", failure_name(g_gl.fail_kind));
        if (g_gl.fail_module[0] || g_gl.fail_symbol[0])
            fprintf(f, " at `%s!%s`", g_gl.fail_module, g_gl.fail_symbol);
        if (g_gl.fail_caller_rva != 0xFFFFFFFFu && g_gl.fail_caller_rva)
            fprintf(f, " from guest RVA `0x%X`", (unsigned)g_gl.fail_caller_rva);
        fprintf(f, "\n\n%s\n", g_gl.fail_message);
    }

    fprintf(f, "\n## Image facts\n\n| field | value |\n|---|---|\n");
    fprintf(f, "| relocations applied | %d in %d block(s) |\n",
            g_gl.reloc_count, g_gl.reloc_blocks);
    fprintf(f, "| section protections | applied: %s |\n",
            g_gl.protect_applied ? "yes" : "no");
    fprintf(f, "| TLS | present: %s, index %lu, data %d bytes, callbacks %d/%d |\n",
            g_gl.tls_present ? "yes" : "no", (unsigned long)g_gl.tls_index,
            g_gl.tls_data_size, g_gl.tls_callbacks_run, g_gl.tls_callback_count);
    fprintf(f, "| .pdata | %d entries, registered: %s |\n", g_gl.pdata_count,
            g_gl.pdata_registered ? "yes" : "no");
    fprintf(f, "| delay imports | %d descriptor(s), %d import(s) |\n",
            g_gl.delay_descriptor_count, g_gl.delay_import_count);
    fprintf(f, "| ABI gate | %d hosted entr%s refused (source ABI allowed: %s) |\n",
            g_gl.abi_refused, g_gl.abi_refused == 1 ? "y" : "ies",
            g_gl.source_abi_allowed ? "yes" : "no");
    fprintf(f, "| companion DLLs | %d mapped, %d refused |\n",
            g_gl.companion_count, g_gl.companion_refusals);

    if (g_gl.companion_count) {
        fprintf(f, "\n## Companion DLLs\n\n| name | base | imports | .pdata | TLS | "
                   "DllMain | refused |\n|---|---|---|---|---|---|---|\n");
        for (i = 0; i < g_gl.companion_count; i++) {
            const gl_companion* c = &g_gl.companions[i];
            fprintf(f, "| %s | `0x%llX` | %d | %d (%s) | %s | %s | %s |\n",
                    c->name, (unsigned long long)c->base, c->import_count,
                    c->pdata_count, c->pdata_registered ? "registered" : "no",
                    c->tls_present ? "slot lent" : "absent",
                    c->dllmain_called ? (c->dllmain_ok ? "ok" : "FALSE") : "no entry",
                    c->refused);
        }
    }

    fprintf(f, "\n## Imports\n\n| module | symbol | kind | binding | stage | note |\n"
               "|---|---|---|---|---|---|\n");
    for (i = 0; i < g_gl.import_count && i < GL_MAX_REPORT_IMPORTS; i++) {
        const gl_import_rec* r = &g_gl.imports[i];
        fprintf(f, "| %s | %s | %s | %s | %s | %s |\n",
                r->module, r->symbol, r->kind ? "delay" : "import",
                binding_name(r->binding),
                r->stage >= 0 ? gl_stage_name(r->stage) : "",
                r->note);
    }

    fprintf(f, "\n## Observed calls\n\n| caller RVA | module!symbol | binding | args |\n"
               "|---|---|---|---|\n");
    for (i = 0; i < g_gl.call_count && i < GL_MAX_REPORT_CALLS; i++) {
        const gl_call_rec* c = &g_gl.calls[i];
        fprintf(f, "| %s | `%s!%s` | %s | `0x%llX`, `0x%llX`, `0x%llX`, `0x%llX` |\n",
                c->caller_rva == 0xFFFFFFFFu ? "external" : "see run.json",
                c->module, c->symbol, binding_name(c->binding),
                (unsigned long long)c->args[0], (unsigned long long)c->args[1],
                (unsigned long long)c->args[2], (unsigned long long)c->args[3]);
    }

    fprintf(f, "\n## Dynamic loads and lookups\n\n| api | module | symbol | decision | "
               "result | error | count |\n|---|---|---|---|---|---|---|\n");
    for (i = 0; i < g_gl.dyn_count && i < 400; i++) {
        const gl_dyn_rec* d = &g_gl.dyn[i];
        fprintf(f, "| %s | %s | %s | %s | `0x%llX` | %u | %u |\n", d->api, d->module,
                d->symbol, d->decision, (unsigned long long)d->result, d->error, d->count);
    }
    fprintf(f, "\n## Stand-in log (gdk-host)\n\n");
    for (i = 0; i < g_gl.standin_count; i++)
        fprintf(f, "- (x%d) %s\n", gl_standin_count_at(i), g_gl.standin[i]);
    if (!g_gl.standin_count) fprintf(f, "- none\n");

    fprintf(f, "\n## Notes\n\n");
    for (i = 0; i < g_gl.note_count; i++) fprintf(f, "- %s\n", g_gl.notes[i]);
    if (!g_gl.note_count) fprintf(f, "- none\n");
    fprintf(f, "\n---\nMapped, relocated and executed locally. No network, no "
               "package-tree access, no identity/Store/save emulation.\n");
    fclose(f);
}

int gl_write_report(void)
{
    char path[MAX_PATH];

    pick_out_dir();
    if (g_gl.opt.verbose) gl_dbg("report: writing to %s", g_out_dir);
    if (!make_dirs(g_out_dir)) {
        fprintf(stderr, "guest-loader: cannot create report directory %s\n", g_out_dir);
        return 0;
    }
    write_json();
    write_summary();
    if (g_gl.opt.verbose) gl_dbg("report: files written");
    _snprintf(path, sizeof(path) - 1, "%s\\run.json", g_out_dir);
    path[sizeof(path) - 1] = '\0';
    gl_trace_eventf("report.written", "run_json=%s furthest_stage=%s",
                    path, gl_stage_name(g_gl.furthest_stage));
    /* The report is the point after which the run may terminate abruptly
     * (TerminateProcess from the VEH/UEF paths), so push the trace now. */
    gl_trace_flush();
    fprintf(stdout, "report: %s\n", path);
    _snprintf(path, sizeof(path) - 1, "%s\\summary.md", g_out_dir);
    path[sizeof(path) - 1] = '\0';
    fprintf(stdout, "summary: %s\n", path);
    fflush(stdout);
    return 1;
}
