/* gltrace.c -- runtime-trace (tools/runtime-trace) integration for the loader.
 *
 * `--trace <path>` used to be forwarded to the proxy environment only, so
 * nothing in this process ever wrote the file.  This unit opens the trace
 * itself: the loader is the first component to run, so it creates trace.jsonl
 * before the guest is mapped and records the loader's own stage transitions,
 * import refusals and stops.  devicex-proxy opens the same path with
 * RT_FLAG_APPEND, so proxy events (slot refusals, PSO creation/miss,
 * ExecuteCommandLists, PresentX, device-removed) land in the same file.
 *
 * Crash safety: every line is one WriteFile on an unbuffered append handle, so
 * a crash loses at most the line in flight.  gl_trace_flush() is called from
 * the loader's own VEH/UEF and from every TerminateProcess path, and the
 * periodic flush worker is stopped (rt_stop_worker) before rt_destroy.
 *
 * The unit is optional: without -DGL_HAVE_RUNTIME_TRACE the build still works
 * and every entry point is a no-op (the same pattern the proxy uses for
 * tools/shader-translate's shader cache).
 */
#include "gl.h"

#include <stdarg.h>

#if defined(GL_HAVE_RUNTIME_TRACE)

#include "runtime_trace.h"

/* One trace per process.  The proxy links its own copy of the library and
 * opens the same path with RT_FLAG_APPEND; FILE_APPEND_DATA makes each line
 * land whole, so the two writers interleave safely. */
static rt_trace* g_trace;
static int g_trace_atexit_installed;

int gl_trace_active(void)
{
    return g_trace != NULL;
}

void gl_trace_flush(void)
{
    if (g_trace) rt_flush(g_trace);
}

void gl_trace_event(const char* event, const char* detail)
{
    if (g_trace && event) rt_event(g_trace, GL_TOOL_NAME, event, detail);
}

void gl_trace_eventf(const char* event, const char* fmt, ...)
{
    char detail[RT_DETAIL_MAX];
    va_list ap;
    if (!g_trace || !event) return;
    detail[0] = '\0';
    if (fmt) {
        va_start(ap, fmt);
        vsnprintf(detail, sizeof(detail), fmt, ap);
        va_end(ap);
    }
    rt_event(g_trace, GL_TOOL_NAME, event, detail);
}

void gl_trace_close(void)
{
    if (!g_trace) return;
    gl_trace_eventf("loader.end", "furthest_stage=%s exit=%d",
                    gl_stage_name(g_gl.furthest_stage),
                    gl_exit_code_for_failure());
    /* rt_stop_worker waits for the flush worker and performs a final flush;
     * rt_destroy then writes trace.stop and closes the handle. */
    rt_stop_worker(g_trace);
    rt_flush(g_trace);
    rt_destroy(g_trace);
    g_trace = NULL;
    g_gl.trace_open = 0;
}

int gl_trace_open(const char* path)
{
    rt_config config;
    HRESULT hr;

    if (g_trace) return 1;
    if (!path || !path[0]) return 0;

    memset(&config, 0, sizeof(config));
    config.struct_size = sizeof(config);
    config.path = path;
    config.default_layer = GL_TOOL_NAME;
    /* Append: the file may already exist from an earlier run, and the proxy
     * appends to it later.  The periodic worker gives "events are on disk
     * while the run is alive" without a FlushFileBuffers per line. */
    config.flags = RT_FLAG_APPEND;
    config.flush_interval_ms = 250;

    hr = rt_create(&config, &g_trace);
    if (FAILED(hr)) {
        g_trace = NULL;
        gl_add_note("--trace: runtime trace could not be opened (%s), HRESULT 0x%08lX",
                    path, (unsigned long)hr);
        return 0;
    }
    g_gl.trace_open = 1;
    if (!g_trace_atexit_installed) {
        g_trace_atexit_installed = 1;
        /* Every `return` from main goes through here, including the usage and
         * load-error paths that never reach gl_run_guest(). */
        atexit(gl_trace_close);
    }
    gl_trace_eventf("loader.start", "target=%s pid=%lu trace=%s",
                    g_gl.opt.target ? g_gl.opt.target : "(unset)",
                    (unsigned long)GetCurrentProcessId(), path);
    /* Stages already recorded before the trace was opened (mapped/relocated
     * are reached later, but a re-opened trace must not lose them). */
    {
        int stage;
        for (stage = 0; stage < GL_STAGE_COUNT; stage++) {
            if (g_gl.stage_mask & (1 << stage)) {
                gl_trace_eventf("loader.stage", "name=%s evidence=%s",
                                gl_stage_name(stage),
                                g_gl.stage_evidence[stage][0]
                                    ? g_gl.stage_evidence[stage] : "");
            }
        }
    }
    return 1;
}

#else  /* !GL_HAVE_RUNTIME_TRACE: built without tools/runtime-trace */

int gl_trace_active(void) { return 0; }
void gl_trace_flush(void) { }
void gl_trace_event(const char* event, const char* detail)
{
    (void)event;
    (void)detail;
}
void gl_trace_eventf(const char* event, const char* fmt, ...)
{
    (void)event;
    (void)fmt;
}
int gl_trace_open(const char* path) { (void)path; return 0; }
void gl_trace_close(void) { }

#endif /* GL_HAVE_RUNTIME_TRACE */
