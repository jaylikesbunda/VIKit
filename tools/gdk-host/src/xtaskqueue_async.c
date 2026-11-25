/* xtaskqueue_async.c -- clean-room XAsync / XAsyncProvider for gdk-host.
 *
 * Written from the public Microsoft Learn reference for XAsync.h and
 * XAsyncProvider.h and the "Asynchronous Programming Model" page.  Where
 * the documentation is silent (cleanup ordering, result retrieval after
 * the completion callback, a failing Begin) the behaviour follows black-box
 * differential observation of the MIT libHttpClient async library; none of
 * its code is used here.
 *
 * Observable contract implemented
 * -------------------------------
 *   * XAsyncBegin calls the provider's Begin synchronously.  A failing
 *     Begin completes the call with that failure (the completion callback
 *     runs) and XAsyncBegin returns S_OK.
 *   * XAsyncSchedule queues DoWork on the queue's work port.  DoWork
 *     returning anything but E_PENDING completes the call with that value
 *     and a zero result size ("library-driven completion").
 *   * XAsyncComplete is first-wins; later calls are ignored.
 *   * The completion callback runs on the completion port.  The provider's
 *     Cleanup runs exactly once:
 *       - library-driven completion with no result payload: immediately,
 *         before the completion callback;
 *       - otherwise after the completion callback returns, unless a
 *         payload is still waiting for XAsyncGetResult;
 *       - after XAsyncGetResult, or straight away when there is no
 *         completion callback and no payload.
 *   * XAsyncGetResult is single-shot: a too-small buffer or a wrong
 *     identity consumes the result.
 *   * XAsyncCancel invokes the provider's Cancel synchronously; the
 *     provider decides when to complete (with E_ABORT).  If the queue is
 *     terminated before DoWork runs, Cancel is invoked, the call completes
 *     with E_ABORT, then Cleanup, then the completion callback.
 *
 * The caller owns the XAsyncBlock and may free it as soon as the
 * completion callback returns (or GetStatus(wait) returns when there is no
 * callback).  The block's 32 internal bytes therefore hold only an
 * (index, generation) id into a state table plus cached status/size; the
 * library never writes the block after delivering completion.
 */
#include "xtaskqueue_internal.h"

#define XAS_BLOCK_SIG 0x31424158u /* "XAB1" */

typedef struct xas_internal {
    uint64_t id;          /* (generation << 32) | (slot + 1); 0 = none */
    uint32_t sig;
    int32_t status;       /* cached final status */
    uint64_t required;    /* cached result size */
    uint64_t reserved;
} xas_internal;

typedef char xas_internal_fits[(sizeof(xas_internal) <= sizeof(((gdkhost_xasync_block*)0)->internal)) ? 1 : -1];

typedef struct xas_state {
    volatile LONG refs;
    SRWLOCK lock;
    uint64_t id;
    gdkhost_xasync_block* block;
    gdkhost_xasync_completion_routine* callback;
    gdkhost_xasync_provider* provider;   /* NULL for XAsyncRun */
    gdkhost_xasync_work* work;           /* XAsyncRun only */
    gdkhost_xasync_provider_data data;
    const void* identity;
    const char* identity_name;
    gdkhost_xtaskqueue_handle queue;     /* owned duplicate */
    gdkhost_hresult status;
    size_t required;
    int completed;
    int cleaned;
    int consumed;
    int in_callback;
    int callback_pending;
    int retired;
    volatile LONG dowork_tid;  /* thread running this call's DoWork, or 0 */
    HANDLE done;
} xas_state;

static volatile LONG64 g_live;
void gdkhost__xasync_count(LONG64 delta) { InterlockedAdd64(&g_live, delta); }
LONG64 gdkhost__xasync_live(void) { return g_live; }

/* ------------------------------------------------------------------ */
/* state table                                                        */
/* ------------------------------------------------------------------ */
typedef struct xas_slot { xas_state* st; uint32_t gen; } xas_slot;
static SRWLOCK g_tab_lock = SRWLOCK_INIT;
static xas_slot* g_tab;
static uint32_t g_tab_cap;

static void st_release(xas_state* st)
{
    if (InterlockedDecrement(&st->refs) == 0) {
        if (st->queue) gdkhost_xtaskqueue_close_handle(st->queue);
        if (st->done) CloseHandle(st->done);
        gdkhost__xasync_count(-1);
        free(st);
    }
}

static int tab_insert(xas_state* st)
{
    uint32_t i;
    AcquireSRWLockExclusive(&g_tab_lock);
    for (i = 0; i < g_tab_cap; ++i)
        if (!g_tab[i].st) break;
    if (i == g_tab_cap) {
        uint32_t ncap = g_tab_cap ? g_tab_cap * 2 : 64;
        xas_slot* nt = (xas_slot*)realloc(g_tab, ncap * sizeof *nt);
        if (!nt) { ReleaseSRWLockExclusive(&g_tab_lock); return 0; }
        memset(nt + g_tab_cap, 0, (ncap - g_tab_cap) * sizeof *nt);
        g_tab = nt;
        g_tab_cap = ncap;
    }
    g_tab[i].gen++;
    if (g_tab[i].gen == 0) g_tab[i].gen = 1;
    g_tab[i].st = st;
    st->id = ((uint64_t)g_tab[i].gen << 32) | (uint64_t)(i + 1);
    ReleaseSRWLockExclusive(&g_tab_lock);
    return 1;
}

static xas_state* tab_lookup(uint64_t id)
{
    xas_state* st = NULL;
    uint32_t slot = (uint32_t)(id & 0xFFFFFFFFu);
    uint32_t gen = (uint32_t)(id >> 32);
    if (slot == 0) return NULL;
    AcquireSRWLockShared(&g_tab_lock);
    if (slot - 1 < g_tab_cap && g_tab[slot - 1].st && g_tab[slot - 1].gen == gen) {
        st = g_tab[slot - 1].st;
        InterlockedIncrement(&st->refs);
    }
    ReleaseSRWLockShared(&g_tab_lock);
    return st;
}

static void tab_remove(xas_state* st)
{
    uint32_t slot = (uint32_t)(st->id & 0xFFFFFFFFu);
    AcquireSRWLockExclusive(&g_tab_lock);
    if (slot - 1 < g_tab_cap && g_tab[slot - 1].st == st) g_tab[slot - 1].st = NULL;
    ReleaseSRWLockExclusive(&g_tab_lock);
}

static xas_internal* block_internal(gdkhost_xasync_block* b)
{
    return (xas_internal*)(void*)b->internal;
}

static xas_state* block_state(gdkhost_xasync_block* b)
{
    xas_internal* in;
    if (!b) return NULL;
    in = block_internal(b);
    if (in->sig != XAS_BLOCK_SIG) return NULL;
    return tab_lookup(in->id);
}

/* ------------------------------------------------------------------ */
/* lifecycle helpers                                                  */
/* ------------------------------------------------------------------ */
static void st_retire_if_done(xas_state* st)
{
    int retire = 0;
    AcquireSRWLockExclusive(&st->lock);
    if (st->completed && st->cleaned && !st->callback_pending && !st->retired) {
        st->retired = 1;
        retire = 1;
    }
    ReleaseSRWLockExclusive(&st->lock);
    if (retire) {
        tab_remove(st);
        st_release(st); /* the table's reference */
    }
}

static void st_cleanup(xas_state* st)
{
    if (st->provider) {
        gdkhost_xasync_provider_data d = st->data;
        (void)st->provider(GDKHOST_XASYNC_OP_CLEANUP, &d);
    }
}

/* Mark cleaned under the lock if `cond`; returns 1 if the caller must run
 * the provider's Cleanup. */
static int st_claim_cleanup(xas_state* st, int cond)
{
    int run = 0;
    AcquireSRWLockExclusive(&st->lock);
    if (cond && !st->cleaned) { st->cleaned = 1; run = 1; }
    ReleaseSRWLockExclusive(&st->lock);
    return run;
}

static void GDKHOST_CALL completion_cb(void* ctx, bool canceled)
{
    xas_state* st = (xas_state*)ctx;
    int need;
    (void)canceled; /* a completion is delivered even on a terminated queue */
    AcquireSRWLockExclusive(&st->lock);
    st->in_callback = 1;
    ReleaseSRWLockExclusive(&st->lock);
    st->callback(st->block);
    AcquireSRWLockExclusive(&st->lock);
    st->in_callback = 0;
    st->callback_pending = 0;
    need = !st->cleaned && (st->required == 0 || st->status < 0 || st->consumed);
    if (need) st->cleaned = 1;
    ReleaseSRWLockExclusive(&st->lock);
    if (need) st_cleanup(st);
    st_retire_if_done(st);
    st_release(st);
}

/* lib = 1 for a library-driven completion (DoWork returned a final value,
 * DoWork was canceled by queue termination, or XAsyncRun's work returned). */
static void st_complete(xas_state* st, gdkhost_hresult hr, size_t required, int lib)
{
    gdkhost_xasync_block* b;
    gdkhost_xasync_completion_routine* cb;
    xas_internal* in;
    int empty;
    if (hr == GDKHOST_E_PENDING) return;
    /* XAsyncComplete from inside the provider's DoWork counts as
     * library-driven: an empty result is cleaned up before the callback */
    if ((DWORD)st->dowork_tid == GetCurrentThreadId()) lib = 1;
    AcquireSRWLockExclusive(&st->lock);
    if (st->completed) { ReleaseSRWLockExclusive(&st->lock); return; }
    st->completed = 1;
    st->status = hr;
    st->required = hr < 0 ? 0 : required;
    b = st->block;
    cb = st->callback;
    if (cb) st->callback_pending = 1;
    in = block_internal(b);
    in->required = (uint64_t)st->required;
    in->status = hr;
    empty = (st->required == 0);
    ReleaseSRWLockExclusive(&st->lock);
    /* Published: a waiter may now return and free the block if there is no
     * completion callback.  Nothing below touches `b` in that case. */
    SetEvent(st->done);

    if (lib && st_claim_cleanup(st, empty)) st_cleanup(st);

    if (cb) {
        gdkhost_hresult shr;
        InterlockedIncrement(&st->refs);
#if GDKHOST_XTQ_MUTATION == 2
        completion_cb(st, false);
        shr = GDKHOST_S_OK;
#elif GDKHOST_XTQ_MUTATION == 1
        shr = gdkhost__xtq_submit(st->queue, GDKHOST_XTASKQUEUE_PORT_WORK, 0, st, completion_cb);
#else
        shr = gdkhost__xtq_submit(st->queue, GDKHOST_XTASKQUEUE_PORT_COMPLETION, 0, st, completion_cb);
#endif
        if (shr < 0) completion_cb(st, true); /* queue terminated: deliver here */
    } else {
        if (st_claim_cleanup(st, empty)) st_cleanup(st);
    }
    st_retire_if_done(st);
}

static void GDKHOST_CALL dowork_cb(void* ctx, bool canceled)
{
    xas_state* st = (xas_state*)ctx;
    int completed;
    gdkhost_hresult hr;
    AcquireSRWLockShared(&st->lock);
    completed = st->completed;
    ReleaseSRWLockShared(&st->lock);
    if (canceled) {
        if (!completed) {
            if (st->provider) {
                gdkhost_xasync_provider_data d = st->data;
                (void)st->provider(GDKHOST_XASYNC_OP_CANCEL, &d);
            }
            st_complete(st, GDKHOST_E_ABORT, 0, 1);
        }
        st_release(st);
        return;
    }
    if (completed) { st_release(st); return; }
    InterlockedExchange(&st->dowork_tid, (LONG)GetCurrentThreadId());
    if (st->work) {
        hr = st->work(st->block);
    } else {
        gdkhost_xasync_provider_data d = st->data;
        hr = st->provider(GDKHOST_XASYNC_OP_DO_WORK, &d);
    }
    InterlockedExchange(&st->dowork_tid, 0);
    if (hr != GDKHOST_E_PENDING) {
        st_complete(st, hr, 0, 1);
        /* the provider may already have completed with a payload; a
         * library-driven completion still cleans up an empty result */
        AcquireSRWLockShared(&st->lock);
        completed = st->completed && st->required == 0;
        ReleaseSRWLockShared(&st->lock);
        if (st_claim_cleanup(st, completed)) st_cleanup(st);
        st_retire_if_done(st);
    }
    st_release(st);
}

/* ------------------------------------------------------------------ */
/* public API                                                         */
/* ------------------------------------------------------------------ */
static gdkhost_hresult begin_common(gdkhost_xasync_block* b, void* context,
                                    const void* identity, const char* name,
                                    gdkhost_xasync_provider* provider,
                                    gdkhost_xasync_work* work)
{
    xas_state* st;
    xas_state* old;
    xas_internal* in;
    gdkhost_xtaskqueue_handle q = NULL;
    gdkhost_hresult hr;
    if (!b) return GDKHOST_E_INVALIDARG;
    if (!provider && !work) return GDKHOST_E_INVALIDARG;
    old = block_state(b);
    if (old) {
        int busy;
        AcquireSRWLockShared(&old->lock);
        busy = !old->completed || old->callback_pending;
        ReleaseSRWLockShared(&old->lock);
        if (busy) { st_release(old); return GDKHOST_E_INVALIDARG; }
        /* completed but its payload was never fetched: release it now */
        if (st_claim_cleanup(old, 1)) st_cleanup(old);
        st_retire_if_done(old);
        st_release(old);
    }
    hr = gdkhost__xtq_resolve(b->queue, &q);
    if (hr < 0) return hr;
    st = (xas_state*)calloc(1, sizeof *st);
    if (!st) { gdkhost_xtaskqueue_close_handle(q); return GDKHOST_E_OUTOFMEMORY; }
    st->refs = 1; /* table */
    InitializeSRWLock(&st->lock);
    st->block = b;
    st->callback = b->callback;
    st->provider = provider;
    st->work = work;
    st->data.async = b;
    st->data.context = context;
    st->identity = identity;
    st->identity_name = name;
    st->queue = q;
    st->status = GDKHOST_E_PENDING;
    st->done = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!st->done || !tab_insert(st)) {
        if (st->done) CloseHandle(st->done);
        gdkhost_xtaskqueue_close_handle(q);
        free(st);
        return GDKHOST_E_OUTOFMEMORY;
    }
    gdkhost__xasync_count(1);
    in = block_internal(b);
    memset(in, 0, sizeof *in);
    in->id = st->id;
    in->sig = XAS_BLOCK_SIG;
    in->status = GDKHOST_E_PENDING;

    if (provider) {
        gdkhost_xasync_provider_data d = st->data;
        hr = provider(GDKHOST_XASYNC_OP_BEGIN, &d);
    } else {
        hr = gdkhost_xasync_schedule(b, 0);
    }
    if (hr < 0) {
        InterlockedIncrement(&st->refs);
        st_complete(st, hr, 0, 0);
        st_release(st);
    }
    return GDKHOST_S_OK;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_begin(
    gdkhost_xasync_block* async_block, void* context, const void* identity,
    const char* identity_name, gdkhost_xasync_provider* provider)
{
    if (!provider) return GDKHOST_E_INVALIDARG;
    return begin_common(async_block, context, identity, identity_name, provider, NULL);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_run(
    gdkhost_xasync_block* async_block, gdkhost_xasync_work* work)
{
    if (!work) return GDKHOST_E_INVALIDARG;
    return begin_common(async_block, NULL, NULL, "XAsyncRun", NULL, work);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_schedule(
    gdkhost_xasync_block* async_block, uint32_t delay_ms)
{
    gdkhost_hresult hr;
    xas_state* st = block_state(async_block);
    if (!st) return GDKHOST_E_INVALIDARG;
    InterlockedIncrement(&st->refs); /* owned by the DoWork entry */
    hr = gdkhost__xtq_submit(st->queue, GDKHOST_XTASKQUEUE_PORT_WORK, delay_ms, st, dowork_cb);
    if (hr < 0) st_release(st);
    st_release(st);
    return hr;
}

GDKHOST_API void GDKHOST_CALL gdkhost_xasync_complete(
    gdkhost_xasync_block* async_block, gdkhost_hresult result, size_t required_buffer_size)
{
    xas_state* st = block_state(async_block);
    if (!st) return;
    st_complete(st, result, required_buffer_size, 0);
    st_release(st);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_get_status(
    gdkhost_xasync_block* async_block, bool wait)
{
    xas_state* st;
    gdkhost_hresult hr;
    if (!async_block) return GDKHOST_E_INVALIDARG;
    if (block_internal(async_block)->sig != XAS_BLOCK_SIG) return GDKHOST_E_INVALIDARG;
    st = block_state(async_block);
    if (!st) return (gdkhost_hresult)block_internal(async_block)->status;
    if (wait) WaitForSingleObject(st->done, INFINITE);
    AcquireSRWLockShared(&st->lock);
    hr = st->status;
    ReleaseSRWLockShared(&st->lock);
    st_release(st);
    return hr;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_get_result_size(
    gdkhost_xasync_block* async_block, size_t* buffer_size)
{
    xas_internal* in;
    gdkhost_hresult status;
    if (!buffer_size) return GDKHOST_E_POINTER;
    *buffer_size = 0;
    if (!async_block) return GDKHOST_E_INVALIDARG;
    in = block_internal(async_block);
    if (in->sig != XAS_BLOCK_SIG) return GDKHOST_E_INVALIDARG;
    status = (gdkhost_hresult)in->status;
    if (status < 0) return status;
    *buffer_size = (size_t)in->required;
    return GDKHOST_S_OK;
}

GDKHOST_API void GDKHOST_CALL gdkhost_xasync_cancel(gdkhost_xasync_block* async_block)
{
    int completed;
    xas_state* st = block_state(async_block);
    if (!st) return;
    AcquireSRWLockShared(&st->lock);
    completed = st->completed;
    ReleaseSRWLockShared(&st->lock);
    if (!completed && st->provider) {
        gdkhost_xasync_provider_data d = st->data;
        (void)st->provider(GDKHOST_XASYNC_OP_CANCEL, &d);
    }
    st_release(st);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xasync_get_result(
    gdkhost_xasync_block* async_block, const void* identity,
    size_t buffer_size, void* buffer, size_t* buffer_used)
{
    xas_internal* in;
    xas_state* st;
    gdkhost_hresult status, hr;
    size_t required;
    int in_cb, usable;
    if (!async_block) return GDKHOST_E_INVALIDARG;
    in = block_internal(async_block);
    if (in->sig != XAS_BLOCK_SIG) return GDKHOST_E_INVALIDARG;
    status = (gdkhost_hresult)in->status;
    if (status == GDKHOST_E_PENDING || status < 0) return status;
    required = (size_t)in->required;
    if (required == 0) {
        if (buffer_used) *buffer_used = 0;
        return GDKHOST_S_OK;
    }
    st = block_state(async_block);
    if (st) {
        AcquireSRWLockExclusive(&st->lock);
        usable = !st->consumed && !st->cleaned;
        in_cb = st->in_callback;
        st->consumed = 1; /* single-shot, even when this call fails */
        ReleaseSRWLockExclusive(&st->lock);
    } else {
        usable = 0;
        in_cb = 0;
    }
    if (buffer_size < required) hr = GDKHOST_E_NOT_SUFFICIENT_BUFFER;
    else if (!usable) hr = GDKHOST_E_ILLEGAL_METHOD_CALL;
    else if (identity != st->identity) hr = GDKHOST_E_INVALIDARG;
    else if (!buffer) hr = GDKHOST_E_INVALIDARG;
    else {
        gdkhost_xasync_provider_data d = st->data;
        d.bufferSize = required;
        d.buffer = buffer;
        hr = st->provider(GDKHOST_XASYNC_OP_GET_RESULT, &d);
        if (hr >= 0 && buffer_used) *buffer_used = required;
    }
    if (st) {
        if (!in_cb && usable && st_claim_cleanup(st, 1)) st_cleanup(st);
        st_retire_if_done(st);
        st_release(st);
    }
    return hr;
}
