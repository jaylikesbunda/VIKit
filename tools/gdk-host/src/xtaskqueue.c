/* xtaskqueue.c -- clean-room XTaskQueue for gdk-host.
 *
 * Written from the public Microsoft Learn reference for XTaskQueue.h and
 * the "Task queue design" conceptual page.  Where the documentation is
 * silent the behaviour was fixed by black-box differential tests against
 * the MIT libHttpClient task queue (see tests/xtaskqueue_scenarios.cpp and
 * extract/vice-parity/runtime-thunks/); none of its code is used here.
 *
 * Model
 * -----
 *   handle  (struct gdkhost_xtaskqueue_object)  one per Create/Duplicate
 *     -> core  (queue identity: termination state, monitors, waiters)
 *          -> two ports (work, completion), shared with composite queues
 *   entry   one submitted callback, owned by the core it was submitted
 *           through (termination cancels only that core's entries)
 *   marker  a termination marker; a core's termination completes once the
 *           marker on each of its ports has been reached and every entry
 *           it owns has finished
 *
 * Dispatch modes
 *   Manual                FIFO per port, drained by XTaskQueueDispatch
 *   ThreadPool            one system thread-pool callback per entry
 *   SerializedThreadPool  one thread-pool drain loop per port, in order
 *   Immediate             run on the submitting thread before returning
 * Delayed entries live on one process-wide timer thread until due.
 *
 * No user callback is ever invoked while a lock is held.
 */
#include "xtaskqueue_internal.h"

#define XTQ_HANDLE_SIG 0x48515458u /* "XTQH" */
#define XTQ_PORT_SIG   0x50515458u /* "XTQP" */
#define XTQ_DEAD_SIG   0x44415244u

enum { XTQ_ENTRY_CALLBACK = 1, XTQ_ENTRY_MARKER = 2 };

typedef struct xtq_core xtq_core;
typedef struct xtq_entry xtq_entry;
typedef struct xtq_term xtq_term;
typedef struct gdkhost_xtaskqueue_port_object xtq_port;

struct xtq_entry {
    xtq_entry* next;
    int kind;
    int canceled;
    gdkhost_xtaskqueue_callback* cb;
    void* ctx;
    xtq_core* owner;        /* reference held */
    xtq_port* port;         /* reference held */
    uint32_t port_index;
    uint64_t due_us;
    uint64_t seq;
};

struct gdkhost_xtaskqueue_port_object {
    uint32_t sig;
    volatile LONG refs;
    uint32_t mode;
    SRWLOCK lock;
    CONDITION_VARIABLE cv;
    xtq_entry* head;
    xtq_entry* tail;
    int serial_active;
};

struct xtq_term {
    xtq_term* next;
    gdkhost_xtaskqueue_terminated_callback* cb;
    void* ctx;
    HANDLE done;
    volatile LONG refs;
};

typedef struct xtq_monitor {
    struct xtq_monitor* next;
    uint64_t token;
    gdkhost_xtaskqueue_monitor_callback* cb;
    void* ctx;
    gdkhost_xtaskqueue_handle handle;
} xtq_monitor;

typedef struct xtq_waiter {
    struct xtq_waiter* next;
    uint64_t token;
    PTP_WAIT wait;
    HANDLE handle;
    uint32_t port;
    gdkhost_xtaskqueue_callback* cb;
    void* ctx;
    xtq_core* core;
    SRWLOCK lock;
    int stopping;
} xtq_waiter;

struct xtq_core {
    volatile LONG refs;
    volatile LONG handles;
    xtq_port* ports[2];
    SRWLOCK lock;
    int terminated;
    int term_fired;
    LONG markers_left;
    LONG64 outstanding;
    xtq_term* terms;        /* first + additional terminations */
    xtq_monitor* monitors;
    xtq_waiter* waiters;
};

struct gdkhost_xtaskqueue_object {
    uint32_t sig;
    xtq_core* core;
};

/* ------------------------------------------------------------------ */
/* statistics                                                         */
/* ------------------------------------------------------------------ */
static volatile LONG64 g_queues_live, g_ports_live, g_submitted, g_dispatched, g_canceled;
static volatile LONG64 g_seq, g_token;

/* ------------------------------------------------------------------ */
/* time                                                               */
/* ------------------------------------------------------------------ */
static uint64_t now_us(void)
{
    static LARGE_INTEGER freq;
    LARGE_INTEGER c;
    if (freq.QuadPart == 0) QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&c);
    return (uint64_t)((double)c.QuadPart * 1000000.0 / (double)freq.QuadPart);
}

/* ------------------------------------------------------------------ */
/* ports and cores: reference counting                                */
/* ------------------------------------------------------------------ */
static xtq_port* port_new(uint32_t mode)
{
    xtq_port* p = (xtq_port*)calloc(1, sizeof *p);
    if (!p) return NULL;
    p->sig = XTQ_PORT_SIG;
    p->refs = 1;
    p->mode = mode;
    InitializeSRWLock(&p->lock);
    InitializeConditionVariable(&p->cv);
    InterlockedIncrement64(&g_ports_live);
    return p;
}

static void port_addref(xtq_port* p) { InterlockedIncrement(&p->refs); }

static void port_release(xtq_port* p)
{
    if (InterlockedDecrement(&p->refs) == 0) {
        p->sig = XTQ_DEAD_SIG;
        InterlockedDecrement64(&g_ports_live);
        free(p);
    }
}

static void core_addref(xtq_core* c) { InterlockedIncrement(&c->refs); }

static void core_release(xtq_core* c)
{
    if (InterlockedDecrement(&c->refs) == 0) {
        xtq_monitor* m = c->monitors;
        while (m) { xtq_monitor* n = m->next; free(m); m = n; }
        port_release(c->ports[0]);
        port_release(c->ports[1]);
        InterlockedDecrement64(&g_queues_live);
        free(c);
    }
}

static xtq_core* core_new(xtq_port* work, xtq_port* completion)
{
    xtq_core* c = (xtq_core*)calloc(1, sizeof *c);
    if (!c) return NULL;
    c->refs = 0;
    c->handles = 0;
    c->ports[0] = work;
    c->ports[1] = completion;
    InitializeSRWLock(&c->lock);
    InterlockedIncrement64(&g_queues_live);
    return c;
}

static gdkhost_xtaskqueue_handle handle_new(xtq_core* c)
{
    gdkhost_xtaskqueue_handle h = (gdkhost_xtaskqueue_handle)calloc(1, sizeof *h);
    if (!h) return NULL;
    h->sig = XTQ_HANDLE_SIG;
    h->core = c;
    core_addref(c);
    InterlockedIncrement(&c->handles);
    return h;
}

int gdkhost__xtq_valid(gdkhost_xtaskqueue_handle h)
{
    return h != NULL && h->sig == XTQ_HANDLE_SIG && h->core != NULL;
}

static int port_valid(gdkhost_xtaskqueue_port_handle p)
{
    return p != NULL && p->sig == XTQ_PORT_SIG;
}

/* ------------------------------------------------------------------ */
/* termination bookkeeping                                            */
/* ------------------------------------------------------------------ */
static void term_release(xtq_term* t)
{
    if (InterlockedDecrement(&t->refs) == 0) {
        if (t->done) CloseHandle(t->done);
        free(t);
    }
}

static void term_fire_list(xtq_term* t)
{
    while (t) {
        xtq_term* n = t->next;
        if (t->cb) t->cb(t->ctx);
        SetEvent(t->done);
        term_release(t);
        t = n;
    }
}

/* Caller holds c->lock.  Returns the list to fire (outside the lock). */
static xtq_term* core_check_terminated_locked(xtq_core* c)
{
    if (c->terminated && !c->term_fired && c->markers_left == 0 && c->outstanding == 0) {
        xtq_term* t = c->terms;
        c->term_fired = 1;
        c->terms = NULL;
        return t;
    }
    return NULL;
}

/* ------------------------------------------------------------------ */
/* monitors                                                           */
/* ------------------------------------------------------------------ */
static void notify_monitors(xtq_core* c, uint32_t port)
{
    xtq_monitor snap[8];
    xtq_monitor* heap = NULL;
    size_t n = 0, cap = 8;
    xtq_monitor* list;
    AcquireSRWLockShared(&c->lock);
    for (xtq_monitor* m = c->monitors; m; m = m->next) {
        if (n == cap) {
            size_t ncap = cap * 2;
            xtq_monitor* nh = (xtq_monitor*)malloc(ncap * sizeof *nh);
            if (!nh) break;
            memcpy(nh, heap ? heap : snap, n * sizeof *nh);
            free(heap);
            heap = nh;
            cap = ncap;
        }
        (heap ? heap : snap)[n++] = *m;
    }
    ReleaseSRWLockShared(&c->lock);
    list = heap ? heap : snap;
    for (size_t i = 0; i < n; ++i)
        list[i].cb(list[i].ctx, list[i].handle, port);
    free(heap);
}

/* ------------------------------------------------------------------ */
/* running entries                                                    */
/* ------------------------------------------------------------------ */
static void port_enqueue(xtq_port* p, xtq_entry* first);

/* The work-port marker has been reached: termination continues with a
 * marker at the tail of the completion port. */
static void enqueue_completion_marker(xtq_core* c)
{
    xtq_entry* m = (xtq_entry*)calloc(1, sizeof *m);
    if (!m) {
        xtq_term* fire;
        AcquireSRWLockExclusive(&c->lock);
        c->markers_left--;
        fire = core_check_terminated_locked(c);
        ReleaseSRWLockExclusive(&c->lock);
        if (fire) term_fire_list(fire);
        return;
    }
    m->kind = XTQ_ENTRY_MARKER;
    m->owner = c;
    m->port = c->ports[1];
    m->port_index = 1;
    core_addref(c);
    port_addref(m->port);
    port_enqueue(m->port, m);
}

static void entry_finish(xtq_entry* e)
{
    xtq_core* c = e->owner;
    xtq_term* fire;
    if (e->kind == XTQ_ENTRY_MARKER && e->port_index == 0) enqueue_completion_marker(c);
    AcquireSRWLockExclusive(&c->lock);
    if (e->kind == XTQ_ENTRY_MARKER) c->markers_left--;
    else c->outstanding--;
    fire = core_check_terminated_locked(c);
    ReleaseSRWLockExclusive(&c->lock);
    if (fire) term_fire_list(fire);
    port_release(e->port);
    core_release(c);
    free(e);
}

static void entry_run(xtq_entry* e)
{
    if (e->kind == XTQ_ENTRY_CALLBACK) {
        InterlockedIncrement64(&g_dispatched);
        if (e->canceled) InterlockedIncrement64(&g_canceled);
        e->cb(e->ctx, e->canceled ? true : false);
    }
    entry_finish(e);
}

static xtq_entry* port_pop_locked(xtq_port* p)
{
    xtq_entry* e = p->head;
    if (e) {
        p->head = e->next;
        if (!p->head) p->tail = NULL;
        e->next = NULL;
    }
    return e;
}

#if GDKHOST_XTQ_MUTATION == 3
/* mutation control: take the newest callback entry (LIFO) */
static xtq_entry* port_pop_lifo_locked(xtq_port* p)
{
    xtq_entry* prev = NULL, *last = NULL, *lastprev = NULL;
    for (xtq_entry* e = p->head; e; prev = e, e = e->next)
        if (e->kind == XTQ_ENTRY_CALLBACK) { last = e; lastprev = prev; }
    if (!last || last == p->head) return port_pop_locked(p);
    lastprev->next = last->next;
    if (p->tail == last) p->tail = lastprev;
    last->next = NULL;
    return last;
}
#endif

static VOID CALLBACK tp_one(PTP_CALLBACK_INSTANCE inst, PVOID ctx)
{
    xtq_port* p = (xtq_port*)ctx;
    xtq_entry* e;
    (void)inst;
    AcquireSRWLockExclusive(&p->lock);
    e = port_pop_locked(p);
    ReleaseSRWLockExclusive(&p->lock);
    if (e) entry_run(e);
    port_release(p);
}

static VOID CALLBACK tp_serial(PTP_CALLBACK_INSTANCE inst, PVOID ctx)
{
    xtq_port* p = (xtq_port*)ctx;
    (void)inst;
    for (;;) {
        xtq_entry* e;
        AcquireSRWLockExclusive(&p->lock);
        e = port_pop_locked(p);
        if (!e) {
            p->serial_active = 0;
            ReleaseSRWLockExclusive(&p->lock);
            break;
        }
        ReleaseSRWLockExclusive(&p->lock);
        entry_run(e);
    }
    port_release(p);
}

static void submit_pool(PTP_SIMPLE_CALLBACK fn, xtq_port* p)
{
    port_addref(p);
    if (!TrySubmitThreadpoolCallback(fn, p, NULL)) {
        /* the system pool refused: run on this thread rather than lose it */
        fn(NULL, p);
    }
}

/* Append a chain of entries (already linked through ->next) to a port and
 * start whatever mode-specific machinery drains it.  Immediate ports run
 * the chain on the calling thread. */
static void port_enqueue(xtq_port* p, xtq_entry* first)
{
    size_t n = 0;
    int start_serial = 0;
    xtq_entry* last = first;
    if (!first) return;
    if (p->mode == GDKHOST_XTASKQUEUE_MODE_IMMEDIATE) {
        while (first) {
            xtq_entry* nx = first->next;
            first->next = NULL;
            entry_run(first);
            first = nx;
        }
        return;
    }
    for (xtq_entry* e = first; e; e = e->next) { ++n; last = e; }
    AcquireSRWLockExclusive(&p->lock);
    if (p->tail) p->tail->next = first; else p->head = first;
    p->tail = last;
    if (p->mode == GDKHOST_XTASKQUEUE_MODE_SERIALIZED_THREAD_POOL && !p->serial_active) {
        p->serial_active = 1;
        start_serial = 1;
    }
    ReleaseSRWLockExclusive(&p->lock);
    switch (p->mode) {
    case GDKHOST_XTASKQUEUE_MODE_MANUAL:
        WakeAllConditionVariable(&p->cv);
        break;
    case GDKHOST_XTASKQUEUE_MODE_THREAD_POOL:
        for (size_t i = 0; i < n; ++i) submit_pool(tp_one, p);
        break;
    case GDKHOST_XTASKQUEUE_MODE_SERIALIZED_THREAD_POOL:
        if (start_serial) submit_pool(tp_serial, p);
        break;
    default:
        break;
    }
}

/* An entry becomes ready: enqueue it, then tell the owner's monitors.
 * For Immediate ports the monitors are told first, because the callback
 * runs (and may finish the entry) inside port_enqueue. */
static void entry_ready(xtq_entry* e)
{
    xtq_core* c = e->owner;
    uint32_t port = e->port_index;
    xtq_port* p = e->port;
    core_addref(c);
    if (p->mode == GDKHOST_XTASKQUEUE_MODE_IMMEDIATE) {
        notify_monitors(c, port);
        port_enqueue(p, e);
    } else {
        port_enqueue(p, e);
        notify_monitors(c, port);
    }
    core_release(c);
}

/* ------------------------------------------------------------------ */
/* delayed entries: one process-wide timer thread                     */
/* ------------------------------------------------------------------ */
static SRWLOCK g_tlock = SRWLOCK_INIT;
static CONDITION_VARIABLE g_tcv = CONDITION_VARIABLE_INIT;
static xtq_entry* g_delayed;
static int g_tthread_started;

static DWORD WINAPI timer_thread(LPVOID unused)
{
    (void)unused;
    AcquireSRWLockExclusive(&g_tlock);
    for (;;) {
        uint64_t now;
        if (!g_delayed) {
            SleepConditionVariableSRW(&g_tcv, &g_tlock, INFINITE, 0);
            continue;
        }
        now = now_us();
        if (g_delayed->due_us <= now) {
            xtq_entry* due = NULL, **tailp = &due;
            while (g_delayed && g_delayed->due_us <= now) {
                xtq_entry* e = g_delayed;
                g_delayed = e->next;
                e->next = NULL;
                *tailp = e;
                tailp = &e->next;
            }
            ReleaseSRWLockExclusive(&g_tlock);
            while (due) {
                xtq_entry* nx = due->next;
                due->next = NULL;
                entry_ready(due);
                due = nx;
            }
            AcquireSRWLockExclusive(&g_tlock);
            continue;
        } else {
            uint64_t wait_us = g_delayed->due_us - now;
            DWORD ms = (DWORD)((wait_us + 999) / 1000);
            if (ms == 0) ms = 1;
            SleepConditionVariableSRW(&g_tcv, &g_tlock, ms, 0);
        }
    }
    return 0; /* not reached */
}

static void timer_add(xtq_entry* e)
{
    xtq_entry** pp;
    AcquireSRWLockExclusive(&g_tlock);
    if (!g_tthread_started) {
        HANDLE th = CreateThread(NULL, 0, timer_thread, NULL, 0, NULL);
        if (th) {
            CloseHandle(th);
            g_tthread_started = 1;
        }
    }
    pp = &g_delayed;
    while (*pp && ((*pp)->due_us < e->due_us ||
                   ((*pp)->due_us == e->due_us && (*pp)->seq < e->seq)))
        pp = &(*pp)->next;
    e->next = *pp;
    *pp = e;
    ReleaseSRWLockExclusive(&g_tlock);
    WakeAllConditionVariable(&g_tcv);
}

/* Remove every delayed entry owned by `c` on port index `pi`, in due order. */
static xtq_entry* timer_take_owned(xtq_core* c, uint32_t pi)
{
    xtq_entry* out = NULL, **tailp = &out, **pp;
    AcquireSRWLockExclusive(&g_tlock);
    pp = &g_delayed;
    while (*pp) {
        xtq_entry* e = *pp;
        if (e->owner == c && e->port_index == pi) {
            *pp = e->next;
            e->next = NULL;
            *tailp = e;
            tailp = &e->next;
        } else {
            pp = &e->next;
        }
    }
    ReleaseSRWLockExclusive(&g_tlock);
    return out;
}

/* ------------------------------------------------------------------ */
/* submission                                                         */
/* ------------------------------------------------------------------ */
static gdkhost_hresult core_submit(xtq_core* c, uint32_t port, uint32_t delay_ms,
                                   void* ctx, gdkhost_xtaskqueue_callback* cb)
{
    xtq_entry* e;
    if (port > GDKHOST_XTASKQUEUE_PORT_COMPLETION) return GDKHOST_E_INVALIDARG;
    if (!cb) return GDKHOST_E_INVALIDARG;
    e = (xtq_entry*)calloc(1, sizeof *e);
    if (!e) return GDKHOST_E_OUTOFMEMORY;
    AcquireSRWLockExclusive(&c->lock);
    if (c->terminated) {
        ReleaseSRWLockExclusive(&c->lock);
        free(e);
        return GDKHOST_E_ABORT;
    }
    c->outstanding++;
    ReleaseSRWLockExclusive(&c->lock);
    core_addref(c);
    e->kind = XTQ_ENTRY_CALLBACK;
    e->cb = cb;
    e->ctx = ctx;
    e->owner = c;
    e->port_index = port;
    e->port = c->ports[port];
    port_addref(e->port);
    e->seq = (uint64_t)InterlockedIncrement64(&g_seq);
    InterlockedIncrement64(&g_submitted);
    if (delay_ms != 0) {
        e->due_us = now_us() + (uint64_t)delay_ms * 1000u;
        timer_add(e);
    } else {
        entry_ready(e);
    }
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* termination                                                        */
/* ------------------------------------------------------------------ */
static void waiter_stop(xtq_waiter* w);

static VOID CALLBACK tp_fire_term(PTP_CALLBACK_INSTANCE inst, PVOID ctx)
{
    (void)inst;
    term_fire_list((xtq_term*)ctx);
}

static gdkhost_hresult core_terminate(xtq_core* c, bool wait, void* ctx,
                                      gdkhost_xtaskqueue_terminated_callback* cb)
{
    xtq_term* t = (xtq_term*)calloc(1, sizeof *t);
    xtq_waiter* waiters;
    if (!t) return GDKHOST_E_OUTOFMEMORY;
    t->cb = cb;
    t->ctx = ctx;
    t->done = CreateEventW(NULL, TRUE, FALSE, NULL);
    t->refs = 2; /* firing path + this call */
    if (!t->done) { free(t); return GDKHOST_E_OUTOFMEMORY; }

    core_addref(c);
    AcquireSRWLockExclusive(&c->lock);
    if (c->terminated) {
        /* A further termination: its callback runs once the first one has
         * completed (immediately, on the pool, if it already has). */
        int already = c->term_fired;
        if (!already) {
            xtq_term** pp = &c->terms;
            while (*pp) pp = &(*pp)->next;
            *pp = t;
        }
        ReleaseSRWLockExclusive(&c->lock);
        if (already && !TrySubmitThreadpoolCallback(tp_fire_term, t, NULL))
            term_fire_list(t);
        /* matches the observed behaviour: a repeated terminate does not
         * block, even with wait = true; its callback still runs */
        (void)wait;
        term_release(t);
        core_release(c);
        return GDKHOST_S_OK;
    }
    c->terminated = 1;
    c->terms = t;
    c->markers_left = 2;
    waiters = c->waiters;
    c->waiters = NULL;
    ReleaseSRWLockExclusive(&c->lock);

    while (waiters) {
        xtq_waiter* n = waiters->next;
        waiter_stop(waiters);
        waiters = n;
    }

    for (uint32_t pi = 0; pi < 2; ++pi) {
        xtq_port* p = c->ports[pi];
        xtq_entry* chain = timer_take_owned(c, pi);
        xtq_entry* marker = (xtq_entry*)calloc(1, sizeof *marker);
        xtq_entry** tailp = &chain;
        for (xtq_entry* e = chain; e; e = e->next) e->canceled = 1;
        AcquireSRWLockExclusive(&p->lock);
        for (xtq_entry* e = p->head; e; e = e->next)
            if (e->owner == c) e->canceled = 1;
        ReleaseSRWLockExclusive(&p->lock);
        while (*tailp) tailp = &(*tailp)->next;
        if (pi == 1) {
            /* the completion marker is queued when the work marker is reached */
            free(marker);
        } else if (marker) {
            marker->kind = XTQ_ENTRY_MARKER;
            marker->owner = c;
            marker->port = p;
            marker->port_index = pi;
            core_addref(c);
            port_addref(p);
            *tailp = marker;
        } else {
            /* out of memory: account the marker as reached */
            xtq_term* fire;
            AcquireSRWLockExclusive(&c->lock);
            c->markers_left--;
            fire = core_check_terminated_locked(c);
            ReleaseSRWLockExclusive(&c->lock);
            if (fire) term_fire_list(fire);
        }
        port_enqueue(p, chain);
    }

    if (wait) WaitForSingleObject(t->done, INFINITE);
    term_release(t);
    core_release(c);
    return GDKHOST_S_OK;
}

/* ------------------------------------------------------------------ */
/* waiters                                                            */
/* ------------------------------------------------------------------ */
static VOID CALLBACK tp_wait(PTP_CALLBACK_INSTANCE inst, PVOID ctx, PTP_WAIT wait,
                             TP_WAIT_RESULT result)
{
    xtq_waiter* w = (xtq_waiter*)ctx;
    (void)inst;
    (void)result;
    AcquireSRWLockShared(&w->lock);
    if (!w->stopping) {
        ReleaseSRWLockShared(&w->lock);
        (void)core_submit(w->core, w->port, 0, w->ctx, w->cb);
        AcquireSRWLockShared(&w->lock);
        if (!w->stopping) SetThreadpoolWait(wait, w->handle, NULL);
    }
    ReleaseSRWLockShared(&w->lock);
}

static void waiter_stop(xtq_waiter* w)
{
    AcquireSRWLockExclusive(&w->lock);
    w->stopping = 1;
    SetThreadpoolWait(w->wait, NULL, NULL);
    ReleaseSRWLockExclusive(&w->lock);
    WaitForThreadpoolWaitCallbacks(w->wait, TRUE);
    CloseThreadpoolWait(w->wait);
    free(w);
}

/* ------------------------------------------------------------------ */
/* public API                                                         */
/* ------------------------------------------------------------------ */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_create(
    gdkhost_xtaskqueue_dispatch_mode work_mode,
    gdkhost_xtaskqueue_dispatch_mode completion_mode,
    gdkhost_xtaskqueue_handle* queue)
{
    xtq_port* wp;
    xtq_port* cp;
    xtq_core* c;
    gdkhost_xtaskqueue_handle h;
    if (!queue) return GDKHOST_E_POINTER;
    *queue = NULL;
    if (work_mode > GDKHOST_XTASKQUEUE_MODE_IMMEDIATE ||
        completion_mode > GDKHOST_XTASKQUEUE_MODE_IMMEDIATE)
        return GDKHOST_E_INVALIDARG;
    wp = port_new(work_mode);
    cp = port_new(completion_mode);
    c = (wp && cp) ? core_new(wp, cp) : NULL;
    if (!c) {
        if (wp) port_release(wp);
        if (cp) port_release(cp);
        return GDKHOST_E_OUTOFMEMORY;
    }
    h = handle_new(c);
    if (!h) { c->refs = 1; core_release(c); return GDKHOST_E_OUTOFMEMORY; }
    *queue = h;
    return GDKHOST_S_OK;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_get_port(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    gdkhost_xtaskqueue_port_handle* port_handle)
{
    if (!port_handle) return GDKHOST_E_POINTER;
    *port_handle = NULL;
    if (!gdkhost__xtq_valid(queue)) return GDKHOST_E_INVALIDARG;
    if (port > GDKHOST_XTASKQUEUE_PORT_COMPLETION) return GDKHOST_E_INVALIDARG;
    *port_handle = queue->core->ports[port];
    return GDKHOST_S_OK;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_create_composite(
    gdkhost_xtaskqueue_port_handle work_port,
    gdkhost_xtaskqueue_port_handle completion_port,
    gdkhost_xtaskqueue_handle* queue)
{
    xtq_core* c;
    gdkhost_xtaskqueue_handle h;
    if (!queue) return GDKHOST_E_POINTER;
    *queue = NULL;
    if (!port_valid(work_port) || !port_valid(completion_port)) return GDKHOST_E_INVALIDARG;
    port_addref(work_port);
    port_addref(completion_port);
    c = core_new(work_port, completion_port);
    if (!c) {
        port_release(work_port);
        port_release(completion_port);
        return GDKHOST_E_OUTOFMEMORY;
    }
    h = handle_new(c);
    if (!h) { c->refs = 1; core_release(c); return GDKHOST_E_OUTOFMEMORY; }
    *queue = h;
    return GDKHOST_S_OK;
}

GDKHOST_API bool GDKHOST_CALL gdkhost_xtaskqueue_dispatch(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    uint32_t timeout_ms)
{
    xtq_port* p;
    bool ran = false;
    uint64_t deadline = 0;
    gdkhost_xtaskqueue_handle h = NULL;
    if (gdkhost__xtq_resolve(queue, &h) < 0) return false;
    if (port > GDKHOST_XTASKQUEUE_PORT_COMPLETION) { gdkhost_xtaskqueue_close_handle(h); return false; }
    p = h->core->ports[port];
    if (p->mode != GDKHOST_XTASKQUEUE_MODE_MANUAL) { gdkhost_xtaskqueue_close_handle(h); return false; }
    port_addref(p);
    if (timeout_ms != 0 && timeout_ms != GDKHOST_XTASKQUEUE_INFINITE)
        deadline = now_us() + (uint64_t)timeout_ms * 1000u;
    for (;;) {
        xtq_entry* e;
        AcquireSRWLockExclusive(&p->lock);
        e = p->head;
        if (e && e->kind == XTQ_ENTRY_MARKER) {
            port_pop_locked(p);
            ReleaseSRWLockExclusive(&p->lock);
            entry_run(e);
            continue;
        }
        if (e) {
            if (ran) { ReleaseSRWLockExclusive(&p->lock); break; }
#if GDKHOST_XTQ_MUTATION == 3
            e = port_pop_lifo_locked(p);
#else
            port_pop_locked(p);
#endif
            ReleaseSRWLockExclusive(&p->lock);
            entry_run(e);
            ran = true;
            continue;
        }
        if (ran || timeout_ms == 0) { ReleaseSRWLockExclusive(&p->lock); break; }
        if (timeout_ms == GDKHOST_XTASKQUEUE_INFINITE) {
            SleepConditionVariableSRW(&p->cv, &p->lock, INFINITE, 0);
        } else {
            uint64_t now = now_us();
            DWORD ms;
            if (now >= deadline) { ReleaseSRWLockExclusive(&p->lock); break; }
            ms = (DWORD)((deadline - now + 999) / 1000);
            SleepConditionVariableSRW(&p->cv, &p->lock, ms ? ms : 1, 0);
        }
        ReleaseSRWLockExclusive(&p->lock);
    }
    port_release(p);
    gdkhost_xtaskqueue_close_handle(h);
    return ran;
}

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_close_handle(gdkhost_xtaskqueue_handle queue)
{
    xtq_core* c;
    if (!gdkhost__xtq_valid(queue)) return;
    c = queue->core;
    queue->sig = XTQ_DEAD_SIG;
    queue->core = NULL;
    free(queue);
    if (InterlockedDecrement(&c->handles) == 0) {
        /* Closing the last handle does not terminate: callbacks already
         * submitted (including delayed ones) still run, uncanceled, and the
         * queue is freed when the last of them finishes.  Waiters can no
         * longer be unregistered by anyone, so they stop here. */
        xtq_waiter* waiters;
        AcquireSRWLockExclusive(&c->lock);
        waiters = c->waiters;
        c->waiters = NULL;
        ReleaseSRWLockExclusive(&c->lock);
        while (waiters) {
            xtq_waiter* n = waiters->next;
            waiter_stop(waiters);
            waiters = n;
        }
    }
    core_release(c);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_terminate(
    gdkhost_xtaskqueue_handle queue, bool wait, void* callback_context,
    gdkhost_xtaskqueue_terminated_callback* callback)
{
    gdkhost_xtaskqueue_handle h = NULL;
    gdkhost_hresult hr = gdkhost__xtq_resolve(queue, &h);
    if (hr < 0) return hr;
    hr = core_terminate(h->core, wait, callback_context, callback);
    gdkhost_xtaskqueue_close_handle(h);
    return hr;
}

gdkhost_hresult gdkhost__xtq_submit(gdkhost_xtaskqueue_handle queue,
                                    gdkhost_xtaskqueue_port port, uint32_t delay_ms,
                                    void* context, gdkhost_xtaskqueue_callback* callback)
{
    gdkhost_xtaskqueue_handle h = NULL;
    gdkhost_hresult hr = gdkhost__xtq_resolve(queue, &h);
    if (hr < 0) return hr;
    hr = core_submit(h->core, port, delay_ms, context, callback);
    gdkhost_xtaskqueue_close_handle(h);
    return hr;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_submit_callback(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    void* callback_context, gdkhost_xtaskqueue_callback* callback)
{
    return gdkhost__xtq_submit(queue, port, 0, callback_context, callback);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_submit_delayed_callback(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    uint32_t delay_ms, void* callback_context, gdkhost_xtaskqueue_callback* callback)
{
    return gdkhost__xtq_submit(queue, port, delay_ms, callback_context, callback);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_register_waiter(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_port port,
    gdkhost_wait_handle wait_handle, void* callback_context,
    gdkhost_xtaskqueue_callback* callback, gdkhost_xtaskqueue_registration_token* token)
{
    xtq_waiter* w;
    xtq_core* c;
    if (!token) return GDKHOST_E_POINTER;
    token->token = 0;
    if (!gdkhost__xtq_valid(queue) || !wait_handle || !callback) return GDKHOST_E_INVALIDARG;
    if (port > GDKHOST_XTASKQUEUE_PORT_COMPLETION) return GDKHOST_E_INVALIDARG;
    c = queue->core;
    w = (xtq_waiter*)calloc(1, sizeof *w);
    if (!w) return GDKHOST_E_OUTOFMEMORY;
    InitializeSRWLock(&w->lock);
    w->handle = (HANDLE)wait_handle;
    w->port = port;
    w->cb = callback;
    w->ctx = callback_context;
    w->core = c;
    w->token = (uint64_t)InterlockedIncrement64(&g_token);
    w->wait = CreateThreadpoolWait(tp_wait, w, NULL);
    if (!w->wait) { free(w); return GDKHOST_E_OUTOFMEMORY; }
    AcquireSRWLockExclusive(&c->lock);
    if (c->terminated) {
        ReleaseSRWLockExclusive(&c->lock);
        CloseThreadpoolWait(w->wait);
        free(w);
        return GDKHOST_E_ABORT;
    }
    w->next = c->waiters;
    c->waiters = w;
    ReleaseSRWLockExclusive(&c->lock);
    SetThreadpoolWait(w->wait, w->handle, NULL);
    token->token = w->token;
    return GDKHOST_S_OK;
}

static int unregister_waiter(xtq_core* c, uint64_t token)
{
    xtq_waiter* found = NULL;
    AcquireSRWLockExclusive(&c->lock);
    for (xtq_waiter** pp = &c->waiters; *pp; pp = &(*pp)->next) {
        if ((*pp)->token == token) {
            found = *pp;
            *pp = found->next;
            break;
        }
    }
    ReleaseSRWLockExclusive(&c->lock);
    if (found) waiter_stop(found);
    return found != NULL;
}

static int unregister_monitor(xtq_core* c, uint64_t token)
{
    xtq_monitor* found = NULL;
    AcquireSRWLockExclusive(&c->lock);
    for (xtq_monitor** pp = &c->monitors; *pp; pp = &(*pp)->next) {
        if ((*pp)->token == token) {
            found = *pp;
            *pp = found->next;
            break;
        }
    }
    ReleaseSRWLockExclusive(&c->lock);
    free(found);
    return found != NULL;
}

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_unregister_waiter(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_registration_token token)
{
    if (!gdkhost__xtq_valid(queue)) return;
    (void)unregister_waiter(queue->core, token.token);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_duplicate_handle(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_handle* duplicated)
{
    gdkhost_xtaskqueue_handle h;
    if (!duplicated) return GDKHOST_E_POINTER;
    *duplicated = NULL;
    if (!gdkhost__xtq_valid(queue)) return GDKHOST_E_INVALIDARG;
    h = handle_new(queue->core);
    if (!h) return GDKHOST_E_OUTOFMEMORY;
    *duplicated = h;
    return GDKHOST_S_OK;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_register_monitor(
    gdkhost_xtaskqueue_handle queue, void* callback_context,
    gdkhost_xtaskqueue_monitor_callback* callback, gdkhost_xtaskqueue_registration_token* token)
{
    xtq_monitor* m;
    xtq_core* c;
    if (!token) return GDKHOST_E_POINTER;
    token->token = 0;
    if (!gdkhost__xtq_valid(queue) || !callback) return GDKHOST_E_INVALIDARG;
    c = queue->core;
    m = (xtq_monitor*)calloc(1, sizeof *m);
    if (!m) return GDKHOST_E_OUTOFMEMORY;
    m->cb = callback;
    m->ctx = callback_context;
    m->handle = queue;
    m->token = (uint64_t)InterlockedIncrement64(&g_token);
    AcquireSRWLockExclusive(&c->lock);
    {
        /* registration order is notification order */
        xtq_monitor** pp = &c->monitors;
        while (*pp) pp = &(*pp)->next;
        *pp = m;
    }
    ReleaseSRWLockExclusive(&c->lock);
    token->token = m->token;
    return GDKHOST_S_OK;
}

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_unregister_monitor(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_registration_token token)
{
    if (!gdkhost__xtq_valid(queue)) return;
    (void)unregister_monitor(queue->core, token.token);
}

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_unregister_any(
    gdkhost_xtaskqueue_handle queue, gdkhost_xtaskqueue_registration_token token)
{
    if (!gdkhost__xtq_valid(queue)) return;
    if (!unregister_monitor(queue->core, token.token))
        (void)unregister_waiter(queue->core, token.token);
}

/* ------------------------------------------------------------------ */
/* process task queue                                                 */
/* ------------------------------------------------------------------ */
static SRWLOCK g_pq_lock = SRWLOCK_INIT;
static gdkhost_xtaskqueue_handle g_pq;
static int g_pq_explicit; /* set by SetCurrentProcessTaskQueue (incl. NULL) */

static gdkhost_xtaskqueue_handle process_queue_dup(void)
{
    gdkhost_xtaskqueue_handle out = NULL;
    AcquireSRWLockExclusive(&g_pq_lock);
    if (!g_pq && !g_pq_explicit) {
        /* the default process queue: thread pool on both ports */
        (void)gdkhost_xtaskqueue_create(GDKHOST_XTASKQUEUE_MODE_THREAD_POOL,
                                        GDKHOST_XTASKQUEUE_MODE_THREAD_POOL, &g_pq);
    }
    if (g_pq) (void)gdkhost_xtaskqueue_duplicate_handle(g_pq, &out);
    ReleaseSRWLockExclusive(&g_pq_lock);
    return out;
}

gdkhost_hresult gdkhost__xtq_resolve(gdkhost_xtaskqueue_handle in,
                                     gdkhost_xtaskqueue_handle* out)
{
    *out = NULL;
    if (in == NULL) {
        *out = process_queue_dup();
        return *out ? GDKHOST_S_OK : GDKHOST_E_NO_TASK_QUEUE;
    }
    if (!gdkhost__xtq_valid(in)) return GDKHOST_E_INVALIDARG;
    return gdkhost_xtaskqueue_duplicate_handle(in, out);
}

GDKHOST_API bool GDKHOST_CALL gdkhost_xtaskqueue_get_current_process_task_queue(
    gdkhost_xtaskqueue_handle* queue)
{
    gdkhost_xtaskqueue_handle h;
    if (!queue) return false;
    h = process_queue_dup();
    *queue = h;
    return h != NULL;
}

GDKHOST_API void GDKHOST_CALL gdkhost_xtaskqueue_set_current_process_task_queue(
    gdkhost_xtaskqueue_handle queue)
{
    gdkhost_xtaskqueue_handle dup = NULL, old;
    if (queue && gdkhost__xtq_valid(queue))
        (void)gdkhost_xtaskqueue_duplicate_handle(queue, &dup);
    AcquireSRWLockExclusive(&g_pq_lock);
    old = g_pq;
    g_pq = dup;
    g_pq_explicit = 1;
    ReleaseSRWLockExclusive(&g_pq_lock);
    if (old) gdkhost_xtaskqueue_close_handle(old);
}

/* ------------------------------------------------------------------ */
/* diagnostics                                                        */
/* ------------------------------------------------------------------ */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xtaskqueue_get_stats(
    gdkhost_xtaskqueue_stats* stats)
{
    if (!stats) return GDKHOST_E_POINTER;
    if (stats->struct_size != 0 && stats->struct_size < sizeof *stats) return GDKHOST_E_INVALIDARG;
    stats->struct_size = (uint32_t)sizeof *stats;
    stats->version = 1;
    stats->queues_live = (uint64_t)g_queues_live;
    stats->ports_live = (uint64_t)g_ports_live;
    stats->callbacks_submitted = (uint64_t)g_submitted;
    stats->callbacks_dispatched = (uint64_t)g_dispatched;
    stats->callbacks_canceled = (uint64_t)g_canceled;
    stats->asyncs_live = (uint64_t)gdkhost__xasync_live();
    return GDKHOST_S_OK;
}
