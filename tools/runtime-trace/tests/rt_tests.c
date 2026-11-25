/*
 * rt_tests.c - tests for tools/runtime-trace.
 *
 *   rt_tests.exe [--out DIR] [--tag NAME]
 *   rt_tests.exe --crash-child PATH   (internal: crash-flush child process)
 *
 * Covers: concurrent JSONL integrity, streaming visibility, worker flush,
 * explicit flush/destroy, VEH+UEF crash flush (child process), module/RVA
 * resolution, the presentx-bridge adapter signature, global trace and argument
 * validation.
 */
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <stdarg.h>

#include "runtime_trace.h"

static int g_pass, g_fail;

static void check(const char* name, int ok, const char* fmt, ...)
{
    char detail[1024];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(detail, sizeof detail, fmt, ap);
    va_end(ap);
    if (ok) g_pass++; else g_fail++;
    printf("  [%s] %s  %s\n", ok ? "PASS" : "FAIL", name, detail);
}

static char* read_file(const char* path, size_t* out_len)
{
    FILE* f = fopen(path, "rb");
    long n;
    char* buf;
    if (!f) return NULL;
    fseek(f, 0, SEEK_END);
    n = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (n < 0) { fclose(f); return NULL; }
    buf = (char*)malloc((size_t)n + 1);
    if (!buf) { fclose(f); return NULL; }
    if (n && fread(buf, 1, (size_t)n, f) != (size_t)n) { free(buf); fclose(f); return NULL; }
    buf[n] = 0;
    fclose(f);
    if (out_len) *out_len = (size_t)n;
    return buf;
}

static int count_lines(const char* buf)
{
    int n = 0;
    const char* p;
    if (!buf) return 0;
    for (p = buf; *p; ++p) if (*p == '\n') n++;
    if (*buf && buf[strlen(buf) - 1] != '\n') n++;
    return n;
}

static int count_event(const char* buf, const char* event)
{
    char needle[128];
    const char* p;
    int n = 0;
    snprintf(needle, sizeof needle, "\"event\":\"%s\"", event);
    if (!buf) return 0;
    for (p = buf; (p = strstr(p, needle)) != NULL; ++p) n++;
    return n;
}

/* Every line must be a complete JSON object: starts with '{', ends with '}'
 * before the newline, and contains the mandatory keys. */
static int lines_well_formed(const char* buf, int* bad_index)
{
    const char* p = buf;
    int idx = 0;
    if (bad_index) *bad_index = -1;
    while (p && *p) {
        const char* nl = strchr(p, '\n');
        size_t n = nl ? (size_t)(nl - p) : strlen(p);
        if (n < 2 || p[0] != '{' || p[n - 1] != '}') { if (bad_index) *bad_index = idx; return 0; }
        if (!strstr(p, "\"ts\":\"") || !strstr(p, "\"tid\":") ||
            !strstr(p, "\"layer\":\"") || !strstr(p, "\"event\":\"")) {
            if (bad_index) *bad_index = idx;
            return 0;
        }
        /* no nested object boundary leaking into the next line */
        if (nl) {
            const char* next = nl + 1;
            if (*next == '{' || *next == 0) { /* fine */ }
            else { if (bad_index) *bad_index = idx; return 0; }
        }
        p = nl ? nl + 1 : NULL;
        idx++;
    }
    return 1;
}

typedef struct worker_arg {
    rt_trace* t;
    int id;
    int count;
} worker_arg;

static DWORD WINAPI worker_main(LPVOID p)
{
    worker_arg* a = (worker_arg*)p;
    int i;
    for (i = 0; i < a->count; ++i)
        rt_eventf(a->t, "test", "worker", "id=%d i=%d", a->id, i);
    return 0;
}

static void test_concurrent(const char* outdir, const char* tag)
{
    char path[MAX_PATH + 128], bad[256] = "";
    rt_config c;
    rt_trace* t = NULL;
    HANDLE th[4];
    worker_arg args[4];
    int i, ok, bad_index = -1;
    char* buf;
    size_t len = 0;
    HRESULT hr;

    snprintf(path, sizeof path, "%s\\rt-%s-concurrent.jsonl", outdir, tag);
    DeleteFileA(path);
    memset(&c, 0, sizeof c);
    c.struct_size = sizeof c;
    c.flags = RT_FLAG_NO_START_EVENT | RT_FLAG_NO_STOP_EVENT;
    c.path = path;
    c.default_layer = "test";
    hr = rt_create(&c, &t);
    if (FAILED(hr)) { check("trace.concurrent", 0, "create hr=0x%08lX", (unsigned long)hr); return; }
    for (i = 0; i < 4; ++i) {
        args[i].t = t; args[i].id = i; args[i].count = 250;
        th[i] = CreateThread(NULL, 0, worker_main, &args[i], 0, NULL);
    }
    WaitForMultipleObjects(4, th, TRUE, 30000);
    for (i = 0; i < 4; ++i) CloseHandle(th[i]);
    rt_destroy(t);

    buf = read_file(path, &len);
    ok = buf && count_event(buf, "worker") == 1000 && lines_well_formed(buf, &bad_index);
    if (!ok) snprintf(bad, sizeof bad, "bad_line=%d", bad_index);
    check("trace.concurrent", ok, "events=%d bytes=%zu %s", buf ? count_event(buf, "worker") : -1, len, bad);
    free(buf);
}

static void test_streaming_and_worker(const char* outdir, const char* tag)
{
    char path[MAX_PATH + 128];
    rt_config c;
    rt_trace* t = NULL;
    char* buf;
    size_t len = 0;
    HRESULT hr;
    int ok;

    snprintf(path, sizeof path, "%s\\rt-%s-worker.jsonl", outdir, tag);
    DeleteFileA(path);
    memset(&c, 0, sizeof c);
    c.struct_size = sizeof c;
    c.flags = RT_FLAG_NO_START_EVENT | RT_FLAG_NO_STOP_EVENT;
    c.path = path;
    c.default_layer = "test";
    c.flush_interval_ms = 20;
    hr = rt_create(&c, &t);
    if (FAILED(hr)) { check("trace.worker_flush", 0, "create hr=0x%08lX", (unsigned long)hr); return; }
    rt_event(t, "test", "stream.a", "one");
    rt_event(t, "test", "stream.b", "two");
    rt_event(t, "test", "stream.c", "three");
    Sleep(150);
    buf = read_file(path, &len);
    ok = buf && count_event(buf, "stream.a") == 1 && count_event(buf, "stream.b") == 1 &&
         count_event(buf, "stream.c") == 1;
    check("trace.worker_flush", ok, "lines_visible_while_alive=%d bytes=%zu", buf ? count_lines(buf) : -1, len);
    free(buf);
    rt_stop_worker(t);
    rt_destroy(t);
    buf = read_file(path, &len);
    ok = buf && count_event(buf, "stream.c") == 1 && lines_well_formed(buf, NULL);
    check("trace.flush_on_stop_and_destroy", ok, "lines=%d bytes=%zu", buf ? count_lines(buf) : -1, len);
    free(buf);
}

static void test_escaping(const char* outdir, const char* tag)
{
    char path[MAX_PATH + 128];
    rt_config c;
    rt_trace* t = NULL;
    char* buf;
    size_t len = 0;
    int before, after;
    HRESULT hr;

    snprintf(path, sizeof path, "%s\\rt-%s-escape.jsonl", outdir, tag);
    DeleteFileA(path);
    memset(&c, 0, sizeof c);
    c.struct_size = sizeof c;
    c.flags = RT_FLAG_NO_START_EVENT | RT_FLAG_NO_STOP_EVENT;
    c.path = path;
    c.default_layer = "test";
    hr = rt_create(&c, &t);
    if (FAILED(hr)) { check("trace.escaping", 0, "create hr=0x%08lX", (unsigned long)hr); return; }
    before = 0;
    rt_event(t, "test", "escape.one", "plain");
    rt_event(t, "test", "escape.two", "quote \" backslash \\ newline \n tab \t end");
    rt_event(t, "test", "escape.three", "plain2");
    rt_destroy(t);
    buf = read_file(path, &len);
    after = buf ? count_lines(buf) : 0;
    check("trace.escaping", buf && after == 3 && lines_well_formed(buf, NULL) &&
          strstr(buf, "quote \\\" backslash \\\\ newline \\n tab \\t end") != NULL,
          "lines=%d bytes=%zu %s", after, len, before ? "before" : "");
    free(buf);
}

static int test_module_rva(void)
{
    char module[64];
    uint64_t rva = rt_module_rva((uint64_t)(uintptr_t)&test_module_rva, module, sizeof module);
    return rva != 0 && module[0] != 0;
}

/* Signature-compatible with pxb_trace_fn. */
typedef void (*pxb_trace_fn_like)(void* user, const char* layer, const char* event,
                                  uint64_t caller_address, const char* detail);

static void test_adapter(const char* outdir, const char* tag)
{
    char path[MAX_PATH + 128];
    rt_config c;
    rt_trace* t = NULL;
    pxb_trace_fn_like fn = rt_pxb_event;
    char* buf;
    size_t len = 0;
    HRESULT hr;

    snprintf(path, sizeof path, "%s\\rt-%s-adapter.jsonl", outdir, tag);
    DeleteFileA(path);
    memset(&c, 0, sizeof c);
    c.struct_size = sizeof c;
    c.flags = RT_FLAG_NO_START_EVENT | RT_FLAG_NO_STOP_EVENT;
    c.path = path;
    c.default_layer = "presentx-bridge";
    hr = rt_create(&c, &t);
    if (FAILED(hr)) { check("trace.pxb_adapter", 0, "create hr=0x%08lX", (unsigned long)hr); return; }
    fn(t, "presentx-bridge", "present",
       (uint64_t)(uintptr_t)&test_adapter, "frame=1 planes=1 ratio=0.42");
    rt_destroy(t);
    buf = read_file(path, &len);
    check("trace.pxb_adapter", buf && count_event(buf, "present") == 1 &&
          strstr(buf, "\"module\":\"") != NULL && strstr(buf, "\"rva\":\"0x") != NULL,
          "bytes=%zu", len);
    free(buf);
}

static void test_global(const char* outdir, const char* tag)
{
    char path[MAX_PATH + 128];
    rt_config c;
    char* buf;
    size_t len = 0;
    HRESULT hr;

    snprintf(path, sizeof path, "%s\\rt-%s-global.jsonl", outdir, tag);
    DeleteFileA(path);
    memset(&c, 0, sizeof c);
    c.struct_size = sizeof c;
    c.flags = RT_FLAG_NO_START_EVENT | RT_FLAG_NO_STOP_EVENT;
    c.path = path;
    c.default_layer = "global";
    hr = rt_global_init(&c);
    if (SUCCEEDED(hr)) {
        rt_geventf("global", "boot", "stage=%d", 3);
        rt_global_shutdown();
    }
    buf = read_file(path, &len);
    check("trace.global_api", SUCCEEDED(hr) && buf && count_event(buf, "boot") == 1,
          "create hr=0x%08lX bytes=%zu", (unsigned long)hr, len);
    free(buf);
}

static void test_bad_args(const char* outdir, const char* tag)
{
    char path[MAX_PATH + 128];
    rt_config c;
    rt_trace* t = NULL;
    rt_stats st;
    HRESULT hr;

    snprintf(path, sizeof path, "%s\\rt-%s-bad.jsonl", outdir, tag);
    DeleteFileA(path);
    memset(&c, 0, sizeof c);
    c.struct_size = 4;
    c.path = path;
    hr = rt_create(&c, &t);
    check("trace.bad_struct_size", hr == E_INVALIDARG && t == NULL, "hr=0x%08lX", (unsigned long)hr);

    memset(&c, 0, sizeof c);
    c.struct_size = sizeof c;
    c.path = path;
    hr = rt_create(&c, &t);
    if (SUCCEEDED(hr)) {
        rt_event(NULL, "test", "null", "ignored");
        rt_event(t, NULL, "default_layer", "ok");
        memset(&st, 0, sizeof st);
        st.struct_size = 4;
        hr = rt_get_stats(t, &st);
        check("trace.stats_bad_size", hr == E_INVALIDARG, "hr=0x%08lX", (unsigned long)hr);
        memset(&st, 0, sizeof st);
        st.struct_size = sizeof st;
        hr = rt_get_stats(t, &st);
        check("trace.stats", SUCCEEDED(hr) && st.lines > 0, "lines=%llu bytes=%llu",
              (unsigned long long)st.lines, (unsigned long long)st.bytes);
        rt_destroy(t);
    } else {
        check("trace.bad_args.create", 0, "hr=0x%08lX", (unsigned long)hr);
    }
}

static int run_crash_child(const char* path)
{
    rt_config c;
    rt_trace* t = NULL;
    HRESULT hr;
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    memset(&c, 0, sizeof c);
    c.struct_size = sizeof c;
    c.flags = RT_FLAG_INSTALL_VEH | RT_FLAG_INSTALL_UEF | RT_FLAG_FLUSH_EACH_EVENT;
    c.path = path;
    c.default_layer = "crash-child";
    hr = rt_create(&c, &t);
    if (FAILED(hr)) return 4;
    rt_eventf(t, "crash-child", "before", "stage=%d", 1);
    RaiseException(0xE0001234u, 0, 0, NULL);
    return 3; /* not reached when the UEF runs */
}

static void test_crash_flush(const char* exe, const char* outdir, const char* tag)
{
    char path[MAX_PATH + 128];
    char cmd[MAX_PATH + 512];
    STARTUPINFOA si;
    PROCESS_INFORMATION pi;
    char* buf;
    size_t len = 0;
    DWORD wait_rc, exit_code = 0;
    int ok;

    snprintf(path, sizeof path, "%s\\rt-%s-crash.jsonl", outdir, tag);
    DeleteFileA(path);
    snprintf(cmd, sizeof cmd, "\"%s\" --crash-child \"%s\"", exe, path);
    memset(&si, 0, sizeof si);
    si.cb = sizeof si;
    memset(&pi, 0, sizeof pi);
    if (!CreateProcessA(NULL, cmd, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
        check("trace.crash_flush", 0, "CreateProcess failed %lu", (unsigned long)GetLastError());
        return;
    }
    wait_rc = WaitForSingleObject(pi.hProcess, 20000);
    if (wait_rc == WAIT_TIMEOUT) TerminateProcess(pi.hProcess, 1);
    GetExitCodeProcess(pi.hProcess, &exit_code);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    buf = read_file(path, &len);
    ok = buf && count_event(buf, "before") == 1 &&
         (count_event(buf, "crash.veh") == 1 || count_event(buf, "crash.uef") == 1);
    check("trace.crash_flush", ok, "wait=%lu exit=%lu bytes=%zu before=%d veh=%d uef=%d",
          (unsigned long)wait_rc, (unsigned long)exit_code, len,
          buf ? count_event(buf, "before") : -1,
          buf ? count_event(buf, "crash.veh") : -1,
          buf ? count_event(buf, "crash.uef") : -1);
    free(buf);
}

int main(int argc, char** argv)
{
    const char* outdir = ".";
    const char* tag = "local";
    char exe[MAX_PATH];
    int i;

    for (i = 1; i < argc; ++i) {
        if (!strcmp(argv[i], "--out") && i + 1 < argc) outdir = argv[++i];
        else if (!strcmp(argv[i], "--tag") && i + 1 < argc) tag = argv[++i];
        else if (!strcmp(argv[i], "--crash-child") && i + 1 < argc) return run_crash_child(argv[++i]);
        else { printf("unknown arg %s\n", argv[i]); return 2; }
    }
    CreateDirectoryA(outdir, NULL);
    GetModuleFileNameA(NULL, exe, MAX_PATH);
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    printf("runtime-trace tests tag=%s out=%s\n", tag, outdir);

    test_bad_args(outdir, tag);
    test_escaping(outdir, tag);
    test_streaming_and_worker(outdir, tag);
    test_concurrent(outdir, tag);
    test_adapter(outdir, tag);
    test_global(outdir, tag);
    check("trace.module_rva", test_module_rva(), "address->module+RVA");
    test_crash_flush(exe, outdir, tag);

    printf("TOTAL: %d passed, %d failed\n", g_pass, g_fail);
    return g_fail ? 1 : 0;
}
