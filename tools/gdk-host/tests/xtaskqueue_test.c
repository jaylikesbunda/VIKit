/* xtaskqueue_test.c -- gdk-host-only checks for XTaskQueue / XAsync /
 * XThread and the runtime provider (QueryApiImpl path).  The behavioural
 * parity with the libHttpClient oracle is covered separately by
 * xtaskqueue_scenarios.cpp + xtaskqueue_compare.py; this test needs no
 * oracle and runs in tests/run_all.ps1. */
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include "gdkhost/gdkhost.h"
#include "gdkhost/xtaskqueue.h"
#include "gdkhost/xgameruntime_provider.h"

static int g_checks, g_failed;
#define CHECK(cond) do { ++g_checks; if (!(cond)) { ++g_failed; \
    printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond); } } while (0)

/* ------------------------------------------------------------------ */
static volatile LONG g_order[16];
static volatile LONG g_n;
static void GDKHOST_CALL cb_order(void* ctx, bool canceled)
{
    LONG i = InterlockedIncrement(&g_n) - 1;
    if (i < 16) g_order[i] = (LONG)(intptr_t)ctx * (canceled ? -1 : 1);
}

static DWORD WINAPI th_flag(LPVOID p)
{
    *(int*)p = gdkhost_xthread_is_time_sensitive() ? 1 : 0;
    return 0;
}

static void test_xthread(void)
{
    int other = -1;
    uint64_t v0 = gdkhost_xthread_time_sensitive_violations();
    HANDLE th;
    CHECK(!gdkhost_xthread_is_time_sensitive());
    gdkhost_xthread_assert_not_time_sensitive();
    CHECK(gdkhost_xthread_time_sensitive_violations() == v0);
    CHECK(gdkhost_xthread_set_time_sensitive(true) == GDKHOST_S_OK);
    CHECK(gdkhost_xthread_is_time_sensitive());
    th = CreateThread(NULL, 0, th_flag, &other, 0, NULL);
    WaitForSingleObject(th, 5000);
    CloseHandle(th);
    CHECK(other == 0); /* per-thread flag */
    gdkhost_xthread_assert_not_time_sensitive();
    CHECK(gdkhost_xthread_time_sensitive_violations() == v0 + 1);
    CHECK(gdkhost_xthread_set_time_sensitive(false) == GDKHOST_S_OK);
    CHECK(!gdkhost_xthread_is_time_sensitive());
}

static void test_queue_basics(void)
{
    gdkhost_xtaskqueue_handle q = NULL, d = NULL;
    gdkhost_xtaskqueue_stats s0, s1;
    memset(&s0, 0, sizeof s0);
    memset(&s1, 0, sizeof s1);
    CHECK(gdkhost_xtaskqueue_get_stats(&s0) == GDKHOST_S_OK);
    CHECK(gdkhost_xtaskqueue_create(9, 0, &q) == GDKHOST_E_INVALIDARG && q == NULL);
    CHECK(gdkhost_xtaskqueue_create(0, 0, NULL) == GDKHOST_E_POINTER);
    CHECK(gdkhost_xtaskqueue_create(GDKHOST_XTASKQUEUE_MODE_MANUAL,
                                    GDKHOST_XTASKQUEUE_MODE_MANUAL, &q) == GDKHOST_S_OK);
    CHECK(gdkhost_xtaskqueue_duplicate_handle(q, &d) == GDKHOST_S_OK && d && d != q);
    g_n = 0;
    for (intptr_t i = 1; i <= 4; ++i)
        CHECK(gdkhost_xtaskqueue_submit_callback(i & 1 ? q : d, GDKHOST_XTASKQUEUE_PORT_WORK,
                                                 (void*)i, cb_order) == GDKHOST_S_OK);
    CHECK(gdkhost_xtaskqueue_submit_callback(q, 7, NULL, cb_order) == GDKHOST_E_INVALIDARG);
    CHECK(!gdkhost_xtaskqueue_dispatch(q, GDKHOST_XTASKQUEUE_PORT_COMPLETION, 0));
    while (gdkhost_xtaskqueue_dispatch(d, GDKHOST_XTASKQUEUE_PORT_WORK, 0)) {}
    CHECK(g_n == 4 && g_order[0] == 1 && g_order[1] == 2 && g_order[2] == 3 && g_order[3] == 4);
    CHECK(gdkhost_xtaskqueue_terminate(q, false, NULL, NULL) == GDKHOST_S_OK);
    CHECK(gdkhost_xtaskqueue_submit_callback(d, 0, (void*)9, cb_order) == GDKHOST_E_ABORT);
    while (gdkhost_xtaskqueue_dispatch(q, GDKHOST_XTASKQUEUE_PORT_WORK, 0)) {}
    while (gdkhost_xtaskqueue_dispatch(q, GDKHOST_XTASKQUEUE_PORT_COMPLETION, 0)) {}
    gdkhost_xtaskqueue_close_handle(q);
    gdkhost_xtaskqueue_close_handle(d);
    CHECK(gdkhost_xtaskqueue_get_stats(&s1) == GDKHOST_S_OK);
    CHECK(s1.queues_live == s0.queues_live);   /* refcounts drained */
    CHECK(s1.ports_live == s0.ports_live);
    /* NULL safety */
    gdkhost_xtaskqueue_close_handle(NULL);
    CHECK(!gdkhost_xtaskqueue_dispatch((gdkhost_xtaskqueue_handle)(void*)&s0, 0, 0));
    CHECK(gdkhost_xtaskqueue_get_port(NULL, 0, NULL) == GDKHOST_E_POINTER);
    CHECK(gdkhost_xasync_get_status(NULL, false) == GDKHOST_E_INVALIDARG);
    gdkhost_xasync_cancel(NULL);
    gdkhost_xasync_complete(NULL, 0, 0);
}

static gdkhost_hresult GDKHOST_CALL work_ok(gdkhost_xasync_block* b) { (void)b; return GDKHOST_S_OK; }
static volatile LONG g_completions;
static void GDKHOST_CALL on_done(gdkhost_xasync_block* b) { (void)b; InterlockedIncrement(&g_completions); }

static void test_async_basics(void)
{
    gdkhost_xtaskqueue_handle q = NULL, saved = NULL;
    gdkhost_xasync_block ab;
    gdkhost_xtaskqueue_stats s0, s1;
    memset(&s0, 0, sizeof s0);
    memset(&s1, 0, sizeof s1);
    gdkhost_xtaskqueue_get_stats(&s0);
    gdkhost_xtaskqueue_create(GDKHOST_XTASKQUEUE_MODE_MANUAL, GDKHOST_XTASKQUEUE_MODE_MANUAL, &q);
    memset(&ab, 0, sizeof ab);
    ab.queue = q;
    ab.callback = on_done;
    g_completions = 0;
    CHECK(gdkhost_xasync_run(&ab, work_ok) == GDKHOST_S_OK);
    CHECK(gdkhost_xasync_get_status(&ab, false) == GDKHOST_E_PENDING);
    CHECK(gdkhost_xtaskqueue_dispatch(q, GDKHOST_XTASKQUEUE_PORT_WORK, 0));
    CHECK(gdkhost_xasync_get_status(&ab, false) == GDKHOST_S_OK);
    CHECK(g_completions == 0);
    CHECK(gdkhost_xtaskqueue_dispatch(q, GDKHOST_XTASKQUEUE_PORT_COMPLETION, 0));
    CHECK(g_completions == 1);
    gdkhost_xtaskqueue_close_handle(q);
    gdkhost_xtaskqueue_get_stats(&s1);
    CHECK(s1.asyncs_live == s0.asyncs_live);
    CHECK(s1.queues_live == s0.queues_live);

    /* no process queue -> E_NO_TASK_QUEUE (0x800701AB) */
    CHECK(gdkhost_xtaskqueue_get_current_process_task_queue(&saved));
    gdkhost_xtaskqueue_set_current_process_task_queue(NULL);
    memset(&ab, 0, sizeof ab);
    CHECK(gdkhost_xasync_run(&ab, work_ok) == GDKHOST_E_NO_TASK_QUEUE);
    CHECK(GDKHOST_E_NO_TASK_QUEUE == (gdkhost_hresult)0x800701AB);
    gdkhost_xtaskqueue_set_current_process_task_queue(saved);
    gdkhost_xtaskqueue_close_handle(saved);
}

/* ------------------------------------------------------------------ */
/* provider: call through the vtable exactly like the package thunks   */
/* ------------------------------------------------------------------ */
typedef struct { void** vtbl; } guest_obj;
typedef gdkhost_hresult (GDKHOST_CALL *pf_create)(void*, uint32_t, uint32_t, gdkhost_xtaskqueue_handle*);
typedef gdkhost_hresult (GDKHOST_CALL *pf_submit)(void*, gdkhost_xtaskqueue_handle, uint32_t, void*,
                                                  gdkhost_xtaskqueue_callback*);
typedef bool (GDKHOST_CALL *pf_dispatch)(void*, gdkhost_xtaskqueue_handle, uint32_t, uint32_t);
typedef void (GDKHOST_CALL *pf_close)(void*, gdkhost_xtaskqueue_handle);
typedef uint32_t (GDKHOST_CALL *pf_release)(void*);
typedef void (GDKHOST_CALL *pf_void0)(void*);
typedef bool (GDKHOST_CALL *pf_bool0)(void*);
typedef gdkhost_hresult (GDKHOST_CALL *pf_set_ts)(void*, bool);
typedef gdkhost_hresult (GDKHOST_CALL *pf_hr2)(void*, void*, void*);
typedef gdkhost_hresult (GDKHOST_CALL *pf_query)(const gdkhost_guid*, const gdkhost_guid*, void**);
typedef gdkhost_hresult (GDKHOST_CALL *pf_init)(uint64_t, uint64_t);

static void test_provider(void)
{
    static const gdkhost_guid iid = GDKHOST_RT_XASYNC_TASKQUEUE_GUID_INIT;
    /* a GUID family from the scan with no anchor (refused, fail-closed) */
    static const gdkhost_guid other = { 0x0DD112ACu, 0x7C24u, 0x448Cu,
                                        { 0xB9, 0x2B, 0x39, 0x60, 0xFB, 0x5B, 0xD3, 0x0C } };
    guest_obj* o = NULL;
    void* out = (void*)1;
    gdkhost_xtaskqueue_handle q = NULL;
    gdkhost_rt_provider_stats st;
    pf_query query = (pf_query)gdkhost_rt_get_proc("QueryApiImpl");
    pf_init init = (pf_init)gdkhost_rt_get_proc("InitializeApiImpl");
    CHECK(query != NULL && init != NULL);
    CHECK(gdkhost_rt_get_proc("InitializeApiImplEx2") != NULL);
    CHECK(gdkhost_rt_get_proc("UninitializeApiImpl") != NULL);
    CHECK(gdkhost_rt_get_proc("XErrorReport") != NULL);
    CHECK(gdkhost_rt_get_proc("GetApiVersionImpl") == NULL);
    CHECK(gdkhost_rt_get_proc("XUserAddAsync") == NULL);
    CHECK(gdkhost_rt_get_proc(NULL) == NULL);
    CHECK(init(0x6336, 0x2712) == GDKHOST_S_OK);
    CHECK(gdkhost_rt_initialize_api_impl_ex2(0x0000633600002712ull, 0x000065F400001832ull, 6, NULL) == GDKHOST_S_OK);
    /* The Scarlett ABI answers an unanchored GUID family with
     * HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED), not E_NOINTERFACE (see the
     * refusal path in src/xgameruntime_provider.c). */
    CHECK(query(&other, &other, &out) == (gdkhost_hresult)0x80070032 && out == NULL);
    CHECK(query(NULL, &iid, &out) == GDKHOST_E_POINTER);
    CHECK(query(&iid, &iid, (void**)&o) == GDKHOST_S_OK && o && o->vtbl);
    if (!o) return;
    CHECK(((pf_create)o->vtbl[12])(o, GDKHOST_XTASKQUEUE_MODE_MANUAL, GDKHOST_XTASKQUEUE_MODE_MANUAL, &q) == GDKHOST_S_OK);
    g_n = 0;
    CHECK(((pf_submit)o->vtbl[18])(o, q, GDKHOST_XTASKQUEUE_PORT_COMPLETION, (void*)5, cb_order) == GDKHOST_S_OK);
    CHECK(!((pf_dispatch)o->vtbl[16])(o, q, GDKHOST_XTASKQUEUE_PORT_WORK, 0));
    CHECK(((pf_dispatch)o->vtbl[16])(o, q, GDKHOST_XTASKQUEUE_PORT_COMPLETION, 0));
    CHECK(g_n == 1 && g_order[0] == 5);
    ((pf_close)o->vtbl[17])(o, q);
    ((pf_void0)o->vtbl[29])(o);                       /* XThreadAssertNotTimeSensitive */
    CHECK(!((pf_bool0)o->vtbl[30])(o));               /* XThreadIsTimeSensitive */
    CHECK(((pf_set_ts)o->vtbl[27])(o, false) == GDKHOST_S_OK);
    CHECK(((pf_hr2)o->vtbl[6])(o, NULL, NULL) == GDKHOST_E_NOTIMPL);  /* unrecovered slot */
    {
        /* slot 4 = guarded XAsyncGetResultSize; never writes into code */
        gdkhost_xasync_block blk;
        size_t sz = 77;
        memset(&blk, 0, sizeof blk);
        CHECK(((pf_hr2)o->vtbl[4])(o, &blk, &sz) == GDKHOST_E_INVALIDARG);
        CHECK(((pf_hr2)o->vtbl[4])(o, &blk, (void*)(uintptr_t)test_provider) == GDKHOST_E_NOTIMPL);
    }
    ((pf_release)o->vtbl[2])(o);
    memset(&st, 0, sizeof st);
    CHECK(gdkhost_rt_provider_get_stats(&st) == GDKHOST_S_OK);
    CHECK(st.queries_served >= 1 && st.queries_refused >= 1 && st.unknown_slot_calls >= 1);
    CHECK(st.last_version_1 == 0x0000633600002712ull);
    CHECK(gdkhost_rt_uninitialize_api_impl() == GDKHOST_S_OK);
}

int main(void)
{
    test_xthread();
    test_queue_basics();
    test_async_basics();
    test_provider();
    printf("xtaskqueue_test: %d checks, %d failed\n", g_checks, g_failed);
    return g_failed ? 1 : 0;
}
