/*
 * runtime_trace.h - crash-safe streaming JSONL trace for first-run diagnostics.
 *
 * Clean-room component.  One line per event is appended to a file as JSON:
 *
 *   {"ts":"2026-01-02T03:04:05.678Z","qpc":1234567,"uptime_ms":12.345,
 *    "tid":4242,"seq":7,"layer":"devicex-proxy","event":"present",
 *    "module":"guest.exe","rva":"0x1a2b","detail":"..."}
 *
 * The writer uses an unbuffered Win32 append handle and writes each complete
 * line with one WriteFile call.  A crash therefore loses at most the line that
 * was being written.  rt_flush() and the optional worker thread push the OS
 * cache to disk; the vectored exception handler (VEH) and unhandled exception
 * filter (UEF) flush synchronously before the process dies.
 *
 * Threading: every function is safe to call concurrently.  The sink callback
 * is called without the internal lock held but may still be called from
 * several threads; it must be thread-safe and must not re-enter the trace.
 *
 * Integration: layers that do not link this library can keep their own
 * logging.  Layers that do link it call rt_geventf() (global trace) or take a
 * handle from rt_create().  A bridge that exposes a callback of the shape
 *
 *   void (*)(void* user, const char* layer, const char* event,
 *            uint64_t caller_address, const char* detail)
 *
 * can point it directly at rt_pxb_event(); the signature is intentionally
 * identical to presentx-bridge's pxb_trace_fn.
 *
 * Builds with MinGW-w64 gcc and MSVC (C11).
 */
#ifndef RUNTIME_TRACE_H
#define RUNTIME_TRACE_H

#include <stdint.h>
#include <stddef.h>
#include <windows.h>

#ifdef __cplusplus
extern "C" {
#endif

#define RT_API_VERSION 1u
#define RT_LINE_MAX    2048u
#define RT_DETAIL_MAX  512u

/* rt_config.flags */
#define RT_FLAG_INSTALL_VEH       0x0001u /* AddVectoredExceptionHandler(1, ...)   */
#define RT_FLAG_INSTALL_UEF       0x0002u /* SetUnhandledExceptionFilter(...)       */
#define RT_FLAG_FLUSH_EACH_EVENT  0x0004u /* FlushFileBuffers after every event     */
#define RT_FLAG_APPEND            0x0008u /* append to an existing file             */
#define RT_FLAG_NO_START_EVENT    0x0010u /* do not write the initial rt.start line */
#define RT_FLAG_NO_STOP_EVENT     0x0020u /* do not write the final rt.stop line    */

typedef struct rt_trace rt_trace;

/* Optional mirror for an in-process console / debugger sink.  Receives the
 * exact JSON line including the trailing newline. */
typedef void (*rt_sink_fn)(void* context, const char* line);

typedef struct rt_config {
    uint32_t    struct_size;        /* = sizeof(rt_config)                        */
    uint32_t    flags;              /* RT_FLAG_*                                  */
    const char* path;               /* UTF-8 path; NULL = "trace.jsonl"           */
    const char* default_layer;      /* used when an event passes layer == NULL    */
    uint32_t    flush_interval_ms;  /* >0 starts a flush worker automatically     */
    uint32_t    reserved;           /* must be 0                                  */
    rt_sink_fn  sink;
    void*       sink_context;
} rt_config;

/* Create a trace.  Returns S_OK, E_POINTER, E_INVALIDARG or a Win32 HRESULT
 * when the file cannot be opened.  When flush_interval_ms is non-zero a worker
 * thread is started (same as rt_start_worker). */
HRESULT rt_create(const rt_config* config, rt_trace** out);
void    rt_destroy(rt_trace* trace);
void    rt_flush(rt_trace* trace);

/* Emit one event.  layer == NULL uses the configured default layer; detail may
 * be NULL.  rt_eventf formats detail with printf rules (bounded to 512 bytes).
 * rt_event/rt_eventf capture the caller return address automatically. */
void rt_event(rt_trace* trace, const char* layer, const char* event, const char* detail);
void rt_eventf(rt_trace* trace, const char* layer, const char* event, const char* fmt, ...);
void rt_event_at(rt_trace* trace, const char* layer, const char* event,
                 uint64_t caller_address, const char* detail);
void rt_eventf_at(rt_trace* trace, const char* layer, const char* event,
                  uint64_t caller_address, const char* fmt, ...);
/* data_json must be a valid JSON object body without the surrounding braces,
 * e.g. "w":640,"h":360.  It is inserted as "data":{...}. */
void rt_event_json(rt_trace* trace, const char* layer, const char* event, const char* data_json);

/* Flush worker.  rt_start_worker is idempotent; rt_stop_worker waits for the
 * worker and performs a final flush. */
HRESULT rt_start_worker(rt_trace* trace);
void    rt_stop_worker(rt_trace* trace);

/* Crash handlers.  Only one trace can own the process-wide handlers at a time;
 * installing a second trace re-points the handlers. */
HRESULT rt_install_crash_handlers(rt_trace* trace);
void    rt_uninstall_crash_handlers(rt_trace* trace);
int     rt_crash_handlers_installed(rt_trace* trace);

/* Resolve address to module base name (UTF-8, basename) and RVA.  Returns the
 * RVA (0 when the address is not inside a known module).  module may be NULL;
 * otherwise it is always NUL-terminated on return. */
uint64_t rt_module_rva(uint64_t address, char* module, size_t module_len);

typedef struct rt_stats {
    uint32_t struct_size;      /* = sizeof(rt_stats)                     */
    uint64_t lines;            /* successfully written event lines       */
    uint64_t bytes;            /* bytes handed to WriteFile              */
    uint64_t dropped;          /* events skipped (no file / write error) */
    uint32_t worker_running;
    uint32_t veh_installed;
    uint32_t uef_installed;
    uint32_t reserved;
} rt_stats;
HRESULT rt_get_stats(rt_trace* trace, rt_stats* out);

/* Process-wide convenience trace.  rt_global_init returns S_FALSE when a trace
 * already exists.  rt_global_shutdown flushes and destroys it.  The gevent*
 * helpers are no-ops when no global trace exists. */
HRESULT   rt_global_init(const rt_config* config);
void      rt_global_shutdown(void);
rt_trace* rt_global(void);
void      rt_gevent(const char* layer, const char* event, const char* detail);
void      rt_geventf(const char* layer, const char* event, const char* fmt, ...);

/* Adapter with the exact signature of presentx-bridge's pxb_trace_fn:
 *   void (*)(void* user, const char* layer, const char* event,
 *            uint64_t caller_address, const char* detail)
 * Pass a trace pointer as user.  caller_address == 0 means "unknown". */
void rt_pxb_event(void* user, const char* layer, const char* event,
                  uint64_t caller_address, const char* detail);

/* Caller address macro for code that wants to forward its own caller. */
#if defined(_MSC_VER)
#include <intrin.h>
#define RT_RETURN_ADDRESS() ((uint64_t)(uintptr_t)_ReturnAddress())
#else
#define RT_RETURN_ADDRESS() ((uint64_t)(uintptr_t)__builtin_return_address(0))
#endif

#ifdef __cplusplus
}
#endif
#endif /* RUNTIME_TRACE_H */
