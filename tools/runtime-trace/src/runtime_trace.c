/*
 * runtime_trace.c - crash-safe streaming JSONL trace implementation (C11).
 *
 * Design notes:
 *   - one Win32 append handle per trace, no CRT buffering;
 *   - each event is formatted into a bounded stack line and written with a
 *     single WriteFile call while holding an SRW lock;
 *   - the VEH/UEF paths use a thread-local line buffer, never allocate, never
 *     call the sink, try the lock and fall back to a direct write, and always
 *     FlushFileBuffers before returning;
 *   - an optional worker thread flushes periodically and on stop.
 */
#ifndef COBJMACROS
#define COBJMACROS
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "runtime_trace.h"

#define RT_DEFAULT_PATH "trace.jsonl"

struct rt_trace {
    SRWLOCK          lock;
    HANDLE           file;
    wchar_t          path_w[1024];
    char             default_layer[64];
    uint32_t         flags;
    DWORD            pid;
    int64_t          qpf;
    int64_t          start_qpc;
    volatile LONG64  seq;
    volatile LONG64  lines;
    volatile LONG64  bytes;
    volatile LONG64  dropped;
    rt_sink_fn       sink;
    void*            sink_ctx;
    HANDLE           worker;
    HANDLE           worker_stop;
    uint32_t         flush_interval_ms;
    volatile LONG    worker_running;
    volatile LONG    veh_installed;
    volatile LONG    uef_installed;
};

/* --------------------------------------------------------------------- */
/* bounded string builder                                                 */
/* --------------------------------------------------------------------- */
typedef struct rt_sb {
    char*  p;
    size_t n;
    size_t cap;
    int    overflow;
} rt_sb;

static void sb_init(rt_sb* b, char* p, size_t cap)
{
    b->p = p;
    b->n = 0;
    b->cap = cap;
    b->overflow = 0;
    if (cap) p[0] = 0;
}

static void sb_mem(rt_sb* b, const char* s, size_t n)
{
    if (b->overflow) return;
    if (n + 1 > b->cap - b->n) { b->overflow = 1; return; }
    memcpy(b->p + b->n, s, n);
    b->n += n;
    b->p[b->n] = 0;
}

static void sb_str(rt_sb* b, const char* s) { sb_mem(b, s, strlen(s)); }

static void sb_ch(rt_sb* b, char c) { sb_mem(b, &c, 1); }

static void sb_json(rt_sb* b, const char* s)
{
    static const char hex[] = "0123456789abcdef";
    const unsigned char* p = (const unsigned char*)s;
    if (!s) return;
    for (; *p; ++p) {
        unsigned char c = *p;
        if (c == '"' || c == '\\') { sb_ch(b, '\\'); sb_ch(b, (char)c); }
        else if (c == '\n') { sb_str(b, "\\n"); }
        else if (c == '\r') { sb_str(b, "\\r"); }
        else if (c == '\t') { sb_str(b, "\\t"); }
        else if (c < 0x20) {
            char esc[6] = { '\\', 'u', '0', '0', hex[c >> 4], hex[c & 15] };
            sb_mem(b, esc, 6);
        } else {
            sb_ch(b, (char)c);
        }
    }
}

static void sb_u64(rt_sb* b, uint64_t v)
{
    char tmp[24];
    int i = 0;
    if (!v) { sb_ch(b, '0'); return; }
    while (v && i < (int)sizeof tmp) { tmp[i++] = (char)('0' + (v % 10u)); v /= 10u; }
    while (i > 0) sb_ch(b, tmp[--i]);
}

static void sb_hex(rt_sb* b, uint64_t v)
{
    static const char hex[] = "0123456789abcdef";
    char tmp[16];
    int i = 0;
    if (!v) { sb_ch(b, '0'); return; }
    while (v && i < 16) { tmp[i++] = hex[v & 15u]; v >>= 4; }
    while (i > 0) sb_ch(b, tmp[--i]);
}

static void sb_digits(rt_sb* b, unsigned v, int width)
{
    char tmp[8];
    int i;
    for (i = width - 1; i >= 0; --i) { tmp[i] = (char)('0' + (v % 10u)); v /= 10u; }
    sb_mem(b, tmp, (size_t)width);
}

static void sb_time(rt_sb* b)
{
    FILETIME ft;
    SYSTEMTIME st;
    GetSystemTimePreciseAsFileTime(&ft);
    FileTimeToSystemTime(&ft, &st);
    sb_digits(b, st.wYear, 4); sb_ch(b, '-');
    sb_digits(b, st.wMonth, 2); sb_ch(b, '-');
    sb_digits(b, st.wDay, 2); sb_ch(b, 'T');
    sb_digits(b, st.wHour, 2); sb_ch(b, ':');
    sb_digits(b, st.wMinute, 2); sb_ch(b, ':');
    sb_digits(b, st.wSecond, 2); sb_ch(b, '.');
    sb_digits(b, st.wMilliseconds, 3); sb_ch(b, 'Z');
}

/* --------------------------------------------------------------------- */
/* small helpers                                                          */
/* --------------------------------------------------------------------- */
static int64_t rt_qpc(void)
{
    LARGE_INTEGER t;
    QueryPerformanceCounter(&t);
    return t.QuadPart;
}

static int64_t rt_qpf(void)
{
    static LARGE_INTEGER f;
    if (!f.QuadPart) QueryPerformanceFrequency(&f);
    return f.QuadPart ? f.QuadPart : 1;
}

uint64_t rt_module_rva(uint64_t address, char* module, size_t module_len)
{
    HMODULE mod = NULL;
    uintptr_t base;
    wchar_t wpath[MAX_PATH];
    char apath[MAX_PATH];
    char* slash;

    if (module && module_len) module[0] = 0;
    if (!address) return 0;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                            GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            (LPCWSTR)(uintptr_t)address, &mod) || !mod)
        return 0;
    base = (uintptr_t)mod;
    if (module && module_len) {
        if (GetModuleFileNameW(mod, wpath, MAX_PATH) &&
            WideCharToMultiByte(CP_UTF8, 0, wpath, -1, apath, (int)sizeof apath, NULL, NULL) > 0) {
            slash = strrchr(apath, '\\');
            if (!slash) slash = strrchr(apath, '/');
            strncpy(module, slash ? slash + 1 : apath, module_len - 1);
            module[module_len - 1] = 0;
        }
    }
    return address >= (uint64_t)base ? (uint64_t)((uintptr_t)address - base) : 0;
}

static int rt_utf8_to_wide(const char* s, wchar_t* out, size_t cap)
{
    int n;
    if (!s || !*s || !out || !cap) return 0;
    n = MultiByteToWideChar(CP_UTF8, 0, s, -1, out, (int)cap);
    if (n <= 0) n = MultiByteToWideChar(CP_ACP, 0, s, -1, out, (int)cap);
    return n > 0;
}

/* --------------------------------------------------------------------- */
/* line formatting                                                        */
/* --------------------------------------------------------------------- */
static size_t rt_build_line(rt_trace* t, const char* layer, const char* event,
                            uint64_t caller_address, const char* detail,
                            const char* data_json, int64_t seq,
                            char* out, size_t cap)
{
    rt_sb b;
    int64_t now = rt_qpc();
    int64_t qpf = t->qpf ? t->qpf : rt_qpf();
    int64_t elapsed = now - t->start_qpc;
    uint64_t up_ms = (uint64_t)(elapsed * 1000 / qpf);
    uint64_t up_frac = (uint64_t)((elapsed * 1000 % qpf) * 1000 / qpf);
    char module[64];
    uint64_t rva;

    sb_init(&b, out, cap);
    sb_str(&b, "{\"ts\":\"");
    sb_time(&b);
    sb_str(&b, "\",\"qpc\":");
    sb_u64(&b, (uint64_t)now);
    sb_str(&b, ",\"uptime_ms\":");
    sb_u64(&b, up_ms);
    sb_ch(&b, '.');
    sb_digits(&b, (unsigned)up_frac, 3);
    sb_str(&b, ",\"tid\":");
    sb_u64(&b, (uint64_t)GetCurrentThreadId());
    sb_str(&b, ",\"seq\":");
    sb_u64(&b, (uint64_t)seq);
    sb_str(&b, ",\"layer\":\"");
    sb_json(&b, layer ? layer : t->default_layer);
    sb_str(&b, "\",\"event\":\"");
    sb_json(&b, event ? event : "");
    sb_ch(&b, '"');

    if (caller_address) {
        rva = rt_module_rva(caller_address, module, sizeof module);
        sb_str(&b, ",\"module\":\"");
        sb_json(&b, module);
        sb_str(&b, "\",\"rva\":\"0x");
        sb_hex(&b, rva);
        sb_ch(&b, '"');
    }
    if (detail && *detail) {
        sb_str(&b, ",\"detail\":\"");
        sb_json(&b, detail);
        sb_ch(&b, '"');
    }
    if (data_json && *data_json) {
        sb_str(&b, ",\"data\":{");
        sb_str(&b, data_json);
        sb_ch(&b, '}');
    }
    sb_str(&b, "}\n");
    return b.overflow ? 0 : b.n;
}

static size_t rt_build_fallback(rt_trace* t, const char* event, int64_t seq,
                                char* out, size_t cap)
{
    rt_sb b;
    sb_init(&b, out, cap);
    sb_str(&b, "{\"ts\":\"");
    sb_time(&b);
    sb_str(&b, "\",\"tid\":");
    sb_u64(&b, (uint64_t)GetCurrentThreadId());
    sb_str(&b, ",\"seq\":");
    sb_u64(&b, (uint64_t)seq);
    sb_str(&b, ",\"layer\":\"");
    sb_json(&b, t->default_layer);
    sb_str(&b, "\",\"event\":\"");
    sb_json(&b, event ? event : "trace.overflow");
    sb_str(&b, "\",\"detail\":\"line truncated\"}\n");
    return b.overflow ? 0 : b.n;
}

/* --------------------------------------------------------------------- */
/* writing                                                                */
/* --------------------------------------------------------------------- */
static int rt_write_locked(rt_trace* t, const char* line, size_t n, int flush)
{
    DWORD wrote = 0;
    if (!t->file || !n) return 0;
    if (!WriteFile(t->file, line, (DWORD)n, &wrote, NULL) || wrote != (DWORD)n) {
        InterlockedIncrement64(&t->dropped);
        return 0;
    }
    InterlockedIncrement64(&t->lines);
    InterlockedAdd64(&t->bytes, (LONG64)n);
    if (flush) FlushFileBuffers(t->file);
    return 1;
}

static void rt_emit(rt_trace* t, const char* layer, const char* event,
                    uint64_t caller_address, const char* detail, const char* data_json)
{
    char line[RT_LINE_MAX];
    size_t n;
    int64_t seq;
    int ok;
    if (!t || !t->file) return;
    seq = InterlockedIncrement64(&t->seq);
    n = rt_build_line(t, layer, event, caller_address, detail, data_json, seq,
                      line, sizeof line);
    if (!n) {
        n = rt_build_fallback(t, event, seq, line, sizeof line);
        if (!n) return;
    }
    AcquireSRWLockExclusive(&t->lock);
    ok = rt_write_locked(t, line, n, (t->flags & RT_FLAG_FLUSH_EACH_EVENT) != 0);
    ReleaseSRWLockExclusive(&t->lock);
    if (ok && t->sink) t->sink(t->sink_ctx, line);
}

void rt_flush(rt_trace* t)
{
    if (!t) return;
    AcquireSRWLockExclusive(&t->lock);
    if (t->file) FlushFileBuffers(t->file);
    ReleaseSRWLockExclusive(&t->lock);
}

/* --------------------------------------------------------------------- */
/* public event API                                                       */
/* --------------------------------------------------------------------- */
void rt_event_at(rt_trace* t, const char* layer, const char* event,
                 uint64_t caller_address, const char* detail)
{
    rt_emit(t, layer, event, caller_address, detail, NULL);
}

void rt_event(rt_trace* t, const char* layer, const char* event, const char* detail)
{
    rt_event_at(t, layer, event, RT_RETURN_ADDRESS(), detail);
}

void rt_eventf_at(rt_trace* t, const char* layer, const char* event,
                  uint64_t caller_address, const char* fmt, ...)
{
    char detail[RT_DETAIL_MAX];
    va_list ap;
    detail[0] = 0;
    if (fmt) {
        va_start(ap, fmt);
        vsnprintf(detail, sizeof detail, fmt, ap);
        va_end(ap);
        detail[sizeof detail - 1] = 0;
    }
    rt_emit(t, layer, event, caller_address, detail, NULL);
}

void rt_eventf(rt_trace* t, const char* layer, const char* event, const char* fmt, ...)
{
    char detail[RT_DETAIL_MAX];
    va_list ap;
    detail[0] = 0;
    if (fmt) {
        va_start(ap, fmt);
        vsnprintf(detail, sizeof detail, fmt, ap);
        va_end(ap);
        detail[sizeof detail - 1] = 0;
    }
    rt_emit(t, layer, event, RT_RETURN_ADDRESS(), detail, NULL);
}

void rt_event_json(rt_trace* t, const char* layer, const char* event, const char* data_json)
{
    char data[RT_DETAIL_MAX];
    size_t i, n;
    if (!data_json) { rt_emit(t, layer, event, RT_RETURN_ADDRESS(), NULL, NULL); return; }
    n = strlen(data_json);
    if (n >= sizeof data) n = sizeof data - 1;
    for (i = 0; i < n; ++i) {
        char c = data_json[i];
        data[i] = (c == '\n' || c == '\r') ? ' ' : c;
    }
    data[n] = 0;
    rt_emit(t, layer, event, RT_RETURN_ADDRESS(), NULL, data);
}

void rt_pxb_event(void* user, const char* layer, const char* event,
                  uint64_t caller_address, const char* detail)
{
    rt_event_at((rt_trace*)user, layer, event, caller_address, detail);
}

/* --------------------------------------------------------------------- */
/* flush worker                                                           */
/* --------------------------------------------------------------------- */
static DWORD WINAPI rt_worker_main(LPVOID param)
{
    rt_trace* t = (rt_trace*)param;
    DWORD interval = t->flush_interval_ms ? t->flush_interval_ms : 1000u;
    for (;;) {
        DWORD r = WaitForSingleObject(t->worker_stop, interval);
        rt_flush(t);
        if (r != WAIT_TIMEOUT) break;
    }
    return 0;
}

HRESULT rt_start_worker(rt_trace* t)
{
    if (!t) return E_POINTER;
    if (t->worker) return S_OK;
    if (!t->flush_interval_ms) t->flush_interval_ms = 1000u;
    t->worker_stop = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!t->worker_stop) return HRESULT_FROM_WIN32(GetLastError());
    t->worker = CreateThread(NULL, 0, rt_worker_main, t, 0, NULL);
    if (!t->worker) {
        HRESULT hr = HRESULT_FROM_WIN32(GetLastError());
        CloseHandle(t->worker_stop);
        t->worker_stop = NULL;
        return hr;
    }
    InterlockedExchange(&t->worker_running, 1);
    return S_OK;
}

void rt_stop_worker(rt_trace* t)
{
    if (!t || !t->worker) return;
    SetEvent(t->worker_stop);
    if (WaitForSingleObject(t->worker, 10000) != WAIT_OBJECT_0)
        TerminateThread(t->worker, 0);
    CloseHandle(t->worker);
    t->worker = NULL;
    if (t->worker_stop) { CloseHandle(t->worker_stop); t->worker_stop = NULL; }
    InterlockedExchange(&t->worker_running, 0);
    rt_flush(t);
}

/* --------------------------------------------------------------------- */
/* crash handlers                                                         */
/* --------------------------------------------------------------------- */
static rt_trace* volatile g_crash_trace;
static PVOID g_veh;
static LPTOP_LEVEL_EXCEPTION_FILTER g_prev_uef;
static int g_uef_installed;
static SRWLOCK g_crash_lock = SRWLOCK_INIT;

static void rt_emergency(rt_trace* t, const char* event, DWORD code, uint64_t address)
{
    static _Thread_local char line[RT_LINE_MAX];
    rt_sb b;
    size_t n;
    int64_t seq;

    if (!t || !t->file) return;
    seq = InterlockedIncrement64(&t->seq);
    sb_init(&b, line, sizeof line);
    sb_str(&b, "{\"ts\":\"");
    sb_time(&b);
    sb_str(&b, "\",\"tid\":");
    sb_u64(&b, (uint64_t)GetCurrentThreadId());
    sb_str(&b, ",\"seq\":");
    sb_u64(&b, (uint64_t)seq);
    sb_str(&b, ",\"layer\":\"");
    sb_json(&b, t->default_layer);
    sb_str(&b, "\",\"event\":\"");
    sb_json(&b, event);
    sb_str(&b, "\",\"detail\":\"code=0x");
    sb_hex(&b, code);
    sb_str(&b, " address=0x");
    sb_hex(&b, address);
    sb_str(&b, "\"}\n");
    if (b.overflow) return;
    n = b.n;

    /* Try the lock first; if the fault happened while the lock was held, a
     * direct single WriteFile keeps the trace usable instead of deadlocking. */
    if (TryAcquireSRWLockExclusive(&t->lock)) {
        rt_write_locked(t, line, n, 1);
        ReleaseSRWLockExclusive(&t->lock);
    } else {
        DWORD wrote = 0;
        if (WriteFile(t->file, line, (DWORD)n, &wrote, NULL)) {
            InterlockedIncrement64(&t->lines);
            InterlockedAdd64(&t->bytes, (LONG64)n);
        }
        FlushFileBuffers(t->file);
    }
}

static LONG CALLBACK rt_veh(EXCEPTION_POINTERS* ep)
{
    rt_trace* t = g_crash_trace;
    if (t && ep && ep->ExceptionRecord)
        rt_emergency(t, "crash.veh", ep->ExceptionRecord->ExceptionCode,
                     (uint64_t)(uintptr_t)ep->ExceptionRecord->ExceptionAddress);
    return EXCEPTION_CONTINUE_SEARCH;
}

static LONG WINAPI rt_uef(EXCEPTION_POINTERS* ep)
{
    rt_trace* t = g_crash_trace;
    LPTOP_LEVEL_EXCEPTION_FILTER prev;
    if (t && ep && ep->ExceptionRecord)
        rt_emergency(t, "crash.uef", ep->ExceptionRecord->ExceptionCode,
                     (uint64_t)(uintptr_t)ep->ExceptionRecord->ExceptionAddress);
    prev = g_prev_uef;
    if (prev && prev != rt_uef) return prev(ep);
    return EXCEPTION_EXECUTE_HANDLER;
}

static HRESULT rt_install_handlers(rt_trace* t, int veh, int uef)
{
    if (!t) return E_POINTER;
    AcquireSRWLockExclusive(&g_crash_lock);
    if (veh && !g_veh) {
        g_veh = AddVectoredExceptionHandler(1, rt_veh);
        if (!g_veh) {
            ReleaseSRWLockExclusive(&g_crash_lock);
            return HRESULT_FROM_WIN32(GetLastError());
        }
    }
    if (uef && !g_uef_installed) {
        g_prev_uef = SetUnhandledExceptionFilter(rt_uef);
        g_uef_installed = 1;
    }
    g_crash_trace = t;
    if (veh) InterlockedExchange(&t->veh_installed, 1);
    if (uef) InterlockedExchange(&t->uef_installed, 1);
    ReleaseSRWLockExclusive(&g_crash_lock);
    return S_OK;
}

HRESULT rt_install_crash_handlers(rt_trace* t)
{
    return rt_install_handlers(t, 1, 1);
}

void rt_uninstall_crash_handlers(rt_trace* t)
{
    AcquireSRWLockExclusive(&g_crash_lock);
    if (!t || g_crash_trace == t) {
        if (g_veh) { RemoveVectoredExceptionHandler(g_veh); g_veh = NULL; }
        if (g_uef_installed) {
            SetUnhandledExceptionFilter(g_prev_uef);
            g_prev_uef = NULL;
            g_uef_installed = 0;
        }
        if (g_crash_trace) {
            InterlockedExchange(&g_crash_trace->veh_installed, 0);
            InterlockedExchange(&g_crash_trace->uef_installed, 0);
        }
        g_crash_trace = NULL;
    }
    ReleaseSRWLockExclusive(&g_crash_lock);
}

int rt_crash_handlers_installed(rt_trace* t)
{
    return t && g_crash_trace == t;
}

/* --------------------------------------------------------------------- */
/* create / destroy / stats                                               */
/* --------------------------------------------------------------------- */
HRESULT rt_create(const rt_config* config, rt_trace** out)
{
    rt_trace* t;
    rt_config defaults;
    const char* path;
    DWORD disp;
    HRESULT hr;

    if (!out) return E_POINTER;
    *out = NULL;
    if (config) {
        if (config->struct_size != sizeof(rt_config)) return E_INVALIDARG;
        if (config->reserved != 0) return E_INVALIDARG;
    } else {
        memset(&defaults, 0, sizeof defaults);
        defaults.struct_size = sizeof defaults;
        config = &defaults;
    }

    t = (rt_trace*)calloc(1, sizeof *t);
    if (!t) return E_OUTOFMEMORY;
    InitializeSRWLock(&t->lock);
    t->flags = config->flags;
    t->pid = GetCurrentProcessId();
    t->qpf = rt_qpf();
    t->start_qpc = rt_qpc();
    t->sink = config->sink;
    t->sink_ctx = config->sink_context;
    t->flush_interval_ms = config->flush_interval_ms;
    if (config->default_layer && *config->default_layer) {
        strncpy(t->default_layer, config->default_layer, sizeof t->default_layer - 1);
        t->default_layer[sizeof t->default_layer - 1] = 0;
    } else {
        strcpy(t->default_layer, "runtime-trace");
    }

    path = (config->path && *config->path) ? config->path : RT_DEFAULT_PATH;
    if (!rt_utf8_to_wide(path, t->path_w, sizeof t->path_w / sizeof t->path_w[0])) {
        free(t);
        return E_INVALIDARG;
    }
    disp = (t->flags & RT_FLAG_APPEND) ? OPEN_ALWAYS : CREATE_ALWAYS;
    t->file = CreateFileW(t->path_w, FILE_APPEND_DATA | SYNCHRONIZE,
                          FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, disp,
                          FILE_ATTRIBUTE_NORMAL, NULL);
    if (t->file == INVALID_HANDLE_VALUE) {
        hr = HRESULT_FROM_WIN32(GetLastError());
        t->file = NULL;
        free(t);
        return hr;
    }

    if (!(t->flags & RT_FLAG_NO_START_EVENT))
        rt_eventf(t, "runtime-trace", "trace.start",
                  "api=%u pid=%lu path=%s", RT_API_VERSION, (unsigned long)t->pid, path);
    if (t->flags & (RT_FLAG_INSTALL_VEH | RT_FLAG_INSTALL_UEF)) {
        hr = rt_install_handlers(t, (t->flags & RT_FLAG_INSTALL_VEH) != 0,
                                 (t->flags & RT_FLAG_INSTALL_UEF) != 0);
        if (FAILED(hr)) {
            if (t->file) CloseHandle(t->file);
            free(t);
            return hr;
        }
    }
    if (t->flush_interval_ms) rt_start_worker(t);

    *out = t;
    return S_OK;
}

void rt_destroy(rt_trace* t)
{
    if (!t) return;
    rt_stop_worker(t);
    if (!(t->flags & RT_FLAG_NO_STOP_EVENT))
        rt_eventf(t, "runtime-trace", "trace.stop", "lines=%llu bytes=%llu dropped=%llu",
                  (unsigned long long)t->lines, (unsigned long long)t->bytes,
                  (unsigned long long)t->dropped);
    rt_flush(t);
    if (g_crash_trace == t) rt_uninstall_crash_handlers(t);
    if (t->file) CloseHandle(t->file);
    t->file = NULL;
    free(t);
}

HRESULT rt_get_stats(rt_trace* t, rt_stats* out)
{
    if (!t || !out) return E_POINTER;
    if (out->struct_size != sizeof(rt_stats)) return E_INVALIDARG;
    memset(out, 0, sizeof *out);
    out->struct_size = sizeof *out;
    out->lines = (uint64_t)t->lines;
    out->bytes = (uint64_t)t->bytes;
    out->dropped = (uint64_t)t->dropped;
    out->worker_running = t->worker != NULL;
    out->veh_installed = (uint32_t)t->veh_installed;
    out->uef_installed = (uint32_t)t->uef_installed;
    return S_OK;
}

/* --------------------------------------------------------------------- */
/* global trace                                                           */
/* --------------------------------------------------------------------- */
static rt_trace* g_global;
static SRWLOCK g_global_lock = SRWLOCK_INIT;

HRESULT rt_global_init(const rt_config* config)
{
    rt_trace* t = NULL;
    HRESULT hr;
    AcquireSRWLockExclusive(&g_global_lock);
    if (g_global) {
        ReleaseSRWLockExclusive(&g_global_lock);
        return S_FALSE;
    }
    hr = rt_create(config, &t);
    if (SUCCEEDED(hr)) g_global = t;
    ReleaseSRWLockExclusive(&g_global_lock);
    return hr;
}

void rt_global_shutdown(void)
{
    rt_trace* t;
    AcquireSRWLockExclusive(&g_global_lock);
    t = g_global;
    g_global = NULL;
    ReleaseSRWLockExclusive(&g_global_lock);
    if (t) rt_destroy(t);
}

rt_trace* rt_global(void) { return g_global; }

void rt_gevent(const char* layer, const char* event, const char* detail)
{
    rt_trace* t = g_global;
    if (t) rt_event_at(t, layer, event, RT_RETURN_ADDRESS(), detail);
}

void rt_geventf(const char* layer, const char* event, const char* fmt, ...)
{
    rt_trace* t = g_global;
    char detail[RT_DETAIL_MAX];
    va_list ap;
    detail[0] = 0;
    if (!t) return;
    if (fmt) {
        va_start(ap, fmt);
        vsnprintf(detail, sizeof detail, fmt, ap);
        va_end(ap);
        detail[sizeof detail - 1] = 0;
    }
    rt_event_at(t, layer, event, RT_RETURN_ADDRESS(), detail);
}
