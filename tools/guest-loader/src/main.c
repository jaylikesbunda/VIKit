/* main.c -- CLI and run order.
 *
 *   guest-loader run <exe> [--content-root <dir>] [--out <dir>]
 *                          [--base <hex>] [--proxy <dll>]
 *                          [--bind <module>=<dll>]... [--verbose]
 *
 * Order: read -> map -> relocate -> bind imports -> TLS index/data ->
 * section protections -> .pdata -> TLS callbacks -> entry point.
 */
#include "gl.h"

#include <string.h>

gl_state g_gl;

static void usage(FILE* out)
{
    fprintf(out,
        "guest-loader %s\n"
        "Map a PE32+ image ourselves, resolve its imports and run it to the\n"
        "first initialisation failure.\n\n"
        "  guest-loader run <exe> [options]\n\n"
        "Options:\n"
        "  --content-root <dir>   content root handed to the gdk-host package seam\n"
        "  --out <dir>            report directory (default: out\\<exe stem>)\n"
        "  --base <hex>           map at this base instead of the preferred one\n"
        "  --proxy <dll>          gdk-host proxy DLL (default: beside the tool)\n"
        "  --bind <module>=<dll>  bind a module to a self-compiled fixture DLL\n"
        "  --deny-module <name>   static imports of <name> stop the run when called;\n"
        "                         dynamic loads of it are refused (repeatable)\n"
        "  --deny-network         --deny-module for winhttp, wininet, ws2_32, urlmon,\n"
        "                         dnsapi, iphlpapi, mswsock, httpapi, webservices\n"
        "  --allow-source-abi     accept hosted entries whose ABI is host-defined\n"
        "                         (abi=source); honoured only for self-compiled\n"
        "                         fixtures, refused for every other target\n"
        "  --no-companion-dlls    do not map DLLs found beside the guest\n"
        "  --search-path <dir>    extra directory searched for companion DLLs\n"
        "  --map-drive <L>=<dir>  remap console drive L:\\ onto <dir> for Win32\n"
        "                         file APIs (repeatable; default off)\n"
        "  --dred                 enable D3D12 DRED in the proxy (sets\n"
        "                         PXB_ENABLE_DRED=1 before the proxy is loaded)\n"
        "  --trace <path>         write a runtime trace (trace.jsonl) to <path>:\n"
        "                         the loader records stage transitions, import\n"
        "                         refusals and stops; the proxy appends slot\n"
        "                         refusals, PSOs, ExecuteCommandLists, PresentX\n"
        "                         and device-removed (RUNTIME_TRACE_PATH)\n"
        "  --pso-dump-dir <dir>   forward DEVICEX_DUMP_DIR and PSOX_DUMP_DIR to\n"
        "                         the proxy (dump shader blobs that need translation)\n"
        "  --verbose              one line per stage on stderr\n"
        "  --version              print the version\n\n"
        "The retail package tree is refused. Only self-compiled fixtures are run.\n",
        GL_TOOL_VERSION);
}

static uint64_t parse_hex(const char* text)
{
    uint64_t value = 0;
    if (!text) return 0;
    if (text[0] == '0' && (text[1] == 'x' || text[1] == 'X')) text += 2;
    while (*text) {
        char c = *text++;
        uint32_t digit;
        if (c >= '0' && c <= '9') digit = (uint32_t)(c - '0');
        else if (c >= 'a' && c <= 'f') digit = (uint32_t)(c - 'a' + 10);
        else if (c >= 'A' && c <= 'F') digit = (uint32_t)(c - 'A' + 10);
        else break;
        value = (value << 4) | digit;
    }
    return value;
}

/* Resolve --map-drive entries to absolute host directories.  Default off: no
 * entries means no file API is intercepted at all. */
static int resolve_drive_map(void)
{
    int i;
    g_gl.drive_map_active = 0;
    for (i = 0; i < g_gl.opt.drive_count && i < GL_MAX_DRIVES; i++) {
        char full[MAX_PATH];
        size_t len;
        DWORD attrs;
        if (!GetFullPathNameA(g_gl.opt.drives[i].dir, (DWORD)sizeof(full),
                              full, NULL)) {
            fprintf(stderr, "guest-loader: --map-drive %c: invalid directory %s\n",
                    g_gl.opt.drives[i].letter, g_gl.opt.drives[i].dir);
            return GL_EXIT_USAGE;
        }
        if (gl_path_in_package(full)) {
            fprintf(stderr, "guest-loader: --map-drive %c: %s is inside the "
                            "retail package tree\n",
                    g_gl.opt.drives[i].letter, full);
            return GL_EXIT_USAGE;
        }
        attrs = GetFileAttributesA(full);
        if (attrs == INVALID_FILE_ATTRIBUTES ||
            !(attrs & FILE_ATTRIBUTE_DIRECTORY)) {
            fprintf(stderr, "guest-loader: --map-drive %c: %s is not a directory\n",
                    g_gl.opt.drives[i].letter, full);
            return GL_EXIT_USAGE;
        }
        len = strlen(full);
        while (len > 3 && (full[len - 1] == '\\' || full[len - 1] == '/'))
            full[--len] = '\0';
        strncpy(g_gl.drive_dirs[i], full, sizeof(g_gl.drive_dirs[i]) - 1);
        g_gl.drive_dirs[i][sizeof(g_gl.drive_dirs[i]) - 1] = '\0';
        g_gl.drive_map_active = 1;
    }
    return 0;
}

/* Resolve one operator-supplied path to an absolute host path, refusing the
 * retail package tree (the same guard the content root and drive map use). */
static int resolve_operator_path(const char* what, const char* in,
                                 char* out, size_t out_len)
{
    char full[MAX_PATH];
    DWORD n;
    if (!in || !in[0]) {
        fprintf(stderr, "guest-loader: %s: empty path\n", what);
        return GL_EXIT_USAGE;
    }
    n = GetFullPathNameA(in, (DWORD)sizeof(full), full, NULL);
    if (n == 0 || n >= sizeof(full)) {
        fprintf(stderr, "guest-loader: %s: invalid path %s\n", what, in);
        return GL_EXIT_USAGE;
    }
    if (gl_path_in_package(full)) {
        fprintf(stderr, "guest-loader: %s: %s is inside the retail package tree\n",
                what, full);
        return GL_EXIT_USAGE;
    }
    if (out_len) {
        strncpy(out, full, out_len - 1);
        out[out_len - 1] = '\0';
    }
    return 0;
}

/* Resolve `--trace` (or an inherited RUNTIME_TRACE_PATH) and open the runtime
 * trace before anything is mapped, so trace.jsonl exists for the whole run and
 * carries the loader's own stage transitions.  The same absolute path is put in
 * RUNTIME_TRACE_PATH so devicex-proxy appends its events to the same file.
 * This has to run before the proxy DLL is loaded; it used to happen inside
 * apply_forward_env(), which is after mapping and relocating. */
static int apply_trace_env(void)
{
    const char* inherited;
    int code;

    if (g_gl.opt.trace_path) {
        code = resolve_operator_path("--trace", g_gl.opt.trace_path,
                                     g_gl.trace_path,
                                     sizeof(g_gl.trace_path));
        if (code != 0) return code;
    } else {
        inherited = getenv("RUNTIME_TRACE_PATH");
        if (!inherited || !inherited[0]) return 0;
        code = resolve_operator_path("--trace", inherited, g_gl.trace_path,
                                     sizeof(g_gl.trace_path));
        if (code != 0) return code;
        gl_add_note("runtime trace path inherited from RUNTIME_TRACE_PATH=%s",
                    g_gl.trace_path);
    }
    if (SetEnvironmentVariableA("RUNTIME_TRACE_PATH", g_gl.trace_path)) {
        g_gl.trace_forwarded = 1;
        if (g_gl.opt.trace_path) {
            gl_add_note("--trace forwarded to the proxy (RUNTIME_TRACE_PATH=%s)",
                        g_gl.trace_path);
        }
        if (g_gl.opt.verbose)
            gl_dbg("env: RUNTIME_TRACE_PATH=%s", g_gl.trace_path);
    } else {
        gl_add_note("--trace not forwarded: SetEnvironmentVariableA failed");
    }
    if (!gl_trace_open(g_gl.trace_path)) {
        gl_add_note("--trace: trace.jsonl was not opened; the proxy may still "
                    "write it (RUNTIME_TRACE_PATH is set)");
    }
    return 0;
}

/* Forward --dred / --pso-dump-dir to the proxy through the process
 * environment.  This must run before the proxy DLL is loaded (gl_bind_imports
 * calls load_proxy): devicex-proxy reads DEVICEX_DUMP_DIR at init and the
 * presentx bridge reads PXB_ENABLE_DRED when it starts.  --trace is handled
 * earlier, in apply_trace_env(), because the loader owns the trace itself. */
static int apply_forward_env(void)
{
    if (g_gl.opt.dred) {
        if (SetEnvironmentVariableA("PXB_ENABLE_DRED", "1")) {
            g_gl.dred_forwarded = 1;
            gl_add_note("--dred forwarded to the proxy (PXB_ENABLE_DRED=1)");
            if (g_gl.opt.verbose)
                gl_dbg("env: PXB_ENABLE_DRED=1");
        } else {
            gl_add_note("--dred not forwarded: SetEnvironmentVariableA failed");
        }
    }
    if (g_gl.opt.pso_dump_dir) {
        int code = resolve_operator_path("--pso-dump-dir", g_gl.opt.pso_dump_dir,
                                         g_gl.pso_dump_dir,
                                         sizeof(g_gl.pso_dump_dir));
        if (code != 0) return code;
        /* Best effort: the dump directory is created so the proxy can write
         * into it.  ERROR_ALREADY_EXISTS is success for our purpose. */
        if (!CreateDirectoryA(g_gl.pso_dump_dir, NULL) &&
            GetLastError() != ERROR_ALREADY_EXISTS) {
            gl_add_note("--pso-dump-dir: could not create %s (error %lu); "
                        "the proxy may refuse to dump",
                        g_gl.pso_dump_dir, (unsigned long)GetLastError());
        }
        if (SetEnvironmentVariableA("DEVICEX_DUMP_DIR", g_gl.pso_dump_dir) &&
            SetEnvironmentVariableA("PSOX_DUMP_DIR", g_gl.pso_dump_dir)) {
            g_gl.pso_dump_forwarded = 1;
            gl_add_note("--pso-dump-dir forwarded to the proxy "
                        "(DEVICEX_DUMP_DIR=PSOX_DUMP_DIR=%s)", g_gl.pso_dump_dir);
            if (g_gl.opt.verbose)
                gl_dbg("env: DEVICEX_DUMP_DIR=PSOX_DUMP_DIR=%s", g_gl.pso_dump_dir);
        } else {
            gl_add_note("--pso-dump-dir not forwarded: SetEnvironmentVariableA failed");
        }
    }
    return 0;
}

static int apply_content_root(void)
{
    typedef int32_t (WINAPI *set_root_fn)(const char*);
    set_root_fn fn;
    int32_t hr;

    if (!g_gl.opt.content_root || !g_gl.opt.content_root[0]) return 0;
    if (gl_path_in_package(g_gl.opt.content_root)) {
        gl_add_note("content root refused: it is inside the retail package tree");
        return 0;
    }
    strncpy(g_gl.content_root, g_gl.opt.content_root,
            sizeof(g_gl.content_root) - 1);
    if (!g_gl.proxy_loaded) {
        gl_add_note("content root not applied: gdk-host proxy is not loaded");
        return 0;
    }
    fn = (set_root_fn)(void*)GetProcAddress((HMODULE)g_gl.proxy,
                                            "gdkhost_xgame_set_content_root");
    if (!fn) {
        gl_add_note("content root not applied: proxy has no "
                    "gdkhost_xgame_set_content_root");
        return 0;
    }
    hr = fn(g_gl.content_root);
    if (hr == 0) {
        g_gl.content_root_set = 1;
        gl_add_note("content root applied through the gdk-host package seam");
    } else {
        char note[256];
        snprintf(note, sizeof(note),
                 "gdk-host rejected the content root (HRESULT 0x%08lX)",
                 (unsigned long)(uint32_t)hr);
        gl_add_note(note);
    }
    return g_gl.content_root_set;
}

static int exit_for_failure(void)
{
    switch (g_gl.fail_kind) {
    case GL_FAIL_BOUNDARY:  return GL_EXIT_BOUNDARY;
    case GL_FAIL_UNBOUND:   return GL_EXIT_UNBOUND;
    case GL_FAIL_ABI:       return GL_EXIT_UNBOUND;
    case GL_FAIL_EXCEPTION: return GL_EXIT_UNHANDLED;
    case GL_FAIL_GUARD:     return GL_EXIT_GUARD;
    case GL_FAIL_NONE:      return GL_EXIT_OK;
    default:                return GL_EXIT_LOAD;
    }
}

static void print_result(void)
{
    fprintf(stdout, "guest-loader: %s\n", g_gl.target_name);
    fprintf(stdout, "  furthest stage : %s\n", gl_stage_name(g_gl.furthest_stage));
    if (g_gl.fail_kind == GL_FAIL_NONE) {
        fprintf(stdout, "  first failure  : none (guest returned %d)\n",
                g_gl.guest_exit_code);
    } else {
        fprintf(stdout, "  first failure  : ");
        switch (g_gl.fail_kind) {
        case GL_FAIL_BOUNDARY:  fprintf(stdout, "boundary_reached"); break;
        case GL_FAIL_UNBOUND:   fprintf(stdout, "unbound_import"); break;
        case GL_FAIL_ABI:       fprintf(stdout, "abi_refused"); break;
        case GL_FAIL_EXCEPTION: fprintf(stdout, "unhandled_exception"); break;
        case GL_FAIL_GUARD:     fprintf(stdout, "refused_by_guard"); break;
        default:                fprintf(stdout, "load_error"); break;
        }
        if (g_gl.fail_module[0] || g_gl.fail_symbol[0])
            fprintf(stdout, " %s!%s", g_gl.fail_module, g_gl.fail_symbol);
        if (g_gl.fail_caller_rva != 0xFFFFFFFFu && g_gl.fail_caller_rva)
            fprintf(stdout, " from RVA 0x%X", (unsigned)g_gl.fail_caller_rva);
        fprintf(stdout, "\n");
        if (g_gl.fail_message[0])
            fprintf(stdout, "  %s\n", g_gl.fail_message);
    }
    fflush(stdout);
}

int main(int argc, char** argv)
{
    int i;
    const char* target = NULL;
    int code;

    memset(&g_gl, 0, sizeof(g_gl));
    InitializeSRWLock(&g_gl.lock);
    g_gl.furthest_stage = -1;
    g_gl.fail_caller_rva = 0xFFFFFFFFu;
    g_gl.guest_exit_code = 0;
    g_gl.opt.companion_dlls = 1;   /* mapping beside the guest is on by default */

    if (argc <= 1) {
        usage(stdout);
        return GL_EXIT_USAGE;
    }
    if (!strcmp(argv[1], "--version") || !strcmp(argv[1], "-V")) {
        printf("%s %s\n", GL_TOOL_NAME, GL_TOOL_VERSION);
        return GL_EXIT_OK;
    }
    if (!strcmp(argv[1], "--help") || !strcmp(argv[1], "-h") ||
        !strcmp(argv[1], "help")) {
        usage(stdout);
        return GL_EXIT_OK;
    }

    i = 1;
    if (!strcmp(argv[i], "run")) {
        i++;
        if (i < argc && argv[i][0] != '-') {
            target = argv[i++];
        }
    } else if (argv[i][0] != '-') {
        target = argv[i++];
    }

    for (; i < argc; i++) {
        const char* arg = argv[i];
        if (!strcmp(arg, "--content-root") && i + 1 < argc) {
            g_gl.opt.content_root = argv[++i];
        } else if (!strcmp(arg, "--out") && i + 1 < argc) {
            g_gl.opt.report_dir = argv[++i];
        } else if (!strcmp(arg, "--base") && i + 1 < argc) {
            g_gl.opt.force_base = parse_hex(argv[++i]);
        } else if (!strcmp(arg, "--proxy") && i + 1 < argc) {
            g_gl.opt.proxy_path = argv[++i];
        } else if (!strcmp(arg, "--bind") && i + 1 < argc) {
            char* spec = argv[++i];
            char* eq = strchr(spec, '=');
            if (!eq || g_gl.opt.bind_count >= 16) {
                fprintf(stderr, "guest-loader: invalid --bind (module=path)\n");
                return GL_EXIT_USAGE;
            }
            *eq = '\0';
            g_gl.opt.binds[g_gl.opt.bind_count].module = spec;
            g_gl.opt.binds[g_gl.opt.bind_count].dll = eq + 1;
            g_gl.opt.bind_count++;
        } else if (!strcmp(arg, "--deny-module") && i + 1 < argc) {
            if (g_gl.opt.deny_count >= 32) {
                fprintf(stderr, "guest-loader: too many --deny-module options\n");
                return GL_EXIT_USAGE;
            }
            g_gl.opt.deny[g_gl.opt.deny_count++] = argv[++i];
        } else if (!strcmp(arg, "--deny-network")) {
            g_gl.opt.deny_network = 1;
        } else if (!strcmp(arg, "--allow-source-abi")) {
            g_gl.opt.allow_source_abi = 1;
        } else if (!strcmp(arg, "--no-companion-dlls")) {
            g_gl.opt.companion_dlls = 0;
        } else if (!strcmp(arg, "--search-path") && i + 1 < argc) {
            if (g_gl.opt.search_path_count >= GL_MAX_SEARCH) {
                fprintf(stderr, "guest-loader: too many --search-path options\n");
                return GL_EXIT_USAGE;
            }
            g_gl.opt.search_paths[g_gl.opt.search_path_count++] = argv[++i];
        } else if (!strcmp(arg, "--map-drive") && i + 1 < argc) {
            char* spec = argv[++i];
            char* eq = strchr(spec, '=');
            if (!eq || eq == spec || eq - spec != 1 ||
                !((spec[0] >= 'A' && spec[0] <= 'Z') ||
                  (spec[0] >= 'a' && spec[0] <= 'z')) ||
                !eq[1] || g_gl.opt.drive_count >= GL_MAX_DRIVES) {
                fprintf(stderr, "guest-loader: invalid --map-drive (letter=dir)\n");
                return GL_EXIT_USAGE;
            }
            g_gl.opt.drives[g_gl.opt.drive_count].letter =
                (spec[0] >= 'a' && spec[0] <= 'z')
                    ? (char)(spec[0] - 'a' + 'A') : spec[0];
            g_gl.opt.drives[g_gl.opt.drive_count].dir = eq + 1;
            g_gl.opt.drive_count++;
        } else if (!strcmp(arg, "--dred")) {
            g_gl.opt.dred = 1;
        } else if (!strcmp(arg, "--trace") && i + 1 < argc) {
            g_gl.opt.trace_path = argv[++i];
        } else if (!strcmp(arg, "--pso-dump-dir") && i + 1 < argc) {
            g_gl.opt.pso_dump_dir = argv[++i];
        } else if (!strcmp(arg, "--verbose")) {
            g_gl.opt.verbose = 1;
        } else if (!strcmp(arg, "--help") || !strcmp(arg, "-h")) {
            usage(stdout);
            return GL_EXIT_OK;
        } else {
            fprintf(stderr, "guest-loader: unknown option %s\n", arg);
            usage(stderr);
            return GL_EXIT_USAGE;
        }
    }

    if (!target) {
        fprintf(stderr, "guest-loader: no target executable\n");
        usage(stderr);
        return GL_EXIT_USAGE;
    }
    g_gl.opt.target = target;

    code = resolve_drive_map();
    if (code != 0) return code;

    /* Open trace.jsonl before the image is read: a load failure, a guard
     * refusal and every stage transition must appear in the trace. */
    code = apply_trace_env();
    if (code != 0) return code;

    code = gl_read_target(target);
    if (code != 0) {
        gl_write_report();
        return code;
    }

    g_gl.source_abi_allowed = gl_source_abi_allowed();
    if (g_gl.opt.allow_source_abi && !g_gl.source_abi_allowed) {
        gl_add_note("--allow-source-abi ignored: the target is not a "
                    "self-compiled fixture; the ABI gate stays closed");
    }
    /* The reserve exists whether or not this image has a TLS directory. */
    g_gl.tls_host_reserve = gl_tls_host_reserve();
    g_gl.tls_host_alignment = gl_tls_host_alignment();

    code = gl_map_image();
    if (code != 0) {
        g_gl.fail_kind = GL_FAIL_LOAD;
        gl_write_report();
        return exit_for_failure();
    }
    code = gl_apply_relocations();
    if (code != 0) {
        g_gl.fail_kind = GL_FAIL_RELOC;
        gl_write_report();
        return exit_for_failure();
    }

    /* Forward instrumentation to the proxy before gl_bind_imports() loads it. */
    code = apply_forward_env();
    if (code != 0) {
        gl_write_report();
        return code;
    }

    if (!gl_bind_imports()) {
        g_gl.fail_kind = GL_FAIL_LOAD;
        snprintf(g_gl.fail_message, sizeof(g_gl.fail_message),
                 "import binding failed (out of memory or stub pool)");
        gl_write_report();
        return exit_for_failure();
    }
    gl_hooks_init();
    apply_content_root();

    if (!gl_setup_tls()) {
        g_gl.fail_kind = GL_FAIL_TLS;
        gl_write_report();
        return exit_for_failure();
    }
    if (gl_apply_protections() != 0) {
        g_gl.fail_kind = GL_FAIL_LOAD;
        gl_write_report();
        return exit_for_failure();
    }
    gl_register_pdata();

    gl_run_guest();
    gl_write_report();
    print_result();
    /* Best-effort companion detach after the record exists. */
    gl_companion_teardown();
    gl_trace_close();
    return exit_for_failure();
}
