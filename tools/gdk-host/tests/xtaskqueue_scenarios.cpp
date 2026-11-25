// xtaskqueue_scenarios.cpp -- differential scenario runner for XTaskQueue /
// XAsync.  ONE source, compiled twice:
//
//   -DSC_GDKHOST : against gdk-host (gdkhost/xtaskqueue.h + gdk_names.c)
//   -DSC_ORACLE  : against the libHttpClient Source/Task build that lives
//                  only under extract/vice-parity/runtime-thunks/oracle/build
//
// Authored for VIKit; it contains no oracle code.  Each scenario writes a
// normalised trace:
//
//   O <scenario> <text>   ordered event: compared exactly, in order
//   U <scenario> <text>   unordered event: compared as a multiset
//   X <scenario> <text>   informational, not compared (timings, gdkhost-only)
//
// Handles and thread ids are never printed; threads are classified as
// main / submitter / other.  Every wait has a timeout and prints TIMEOUT
// instead of hanging.
//
// Mutation control: building with -DSC_GDKHOST and a gdk-host compiled with
// -DGDKHOST_XTQ_MUTATION=<n> must make the comparator report differences.

#if defined(SC_ORACLE)
#include "pch.h"
typedef HRESULT SC_HR;
typedef XAsyncOp SC_OP;
#define SC_MODE(x) XTaskQueueDispatchMode::x
#define SC_PORT(x) XTaskQueuePort::x
#define SC_OPV(x) XAsyncOp::x
#define SC_IMPL "oracle"
#define SC_BADMODE ((XTaskQueueDispatchMode)7)
#define SC_BADPORT ((XTaskQueuePort)5)
#else
#define GDKHOST_ENABLE_GDK_NAMES 1
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include "gdkhost/xtaskqueue.h"
typedef gdkhost_hresult SC_HR;
typedef uint32_t SC_OP;
#define SC_MODE_Manual GDKHOST_XTASKQUEUE_MODE_MANUAL
#define SC_MODE_ThreadPool GDKHOST_XTASKQUEUE_MODE_THREAD_POOL
#define SC_MODE_SerializedThreadPool GDKHOST_XTASKQUEUE_MODE_SERIALIZED_THREAD_POOL
#define SC_MODE_Immediate GDKHOST_XTASKQUEUE_MODE_IMMEDIATE
#define SC_MODE(x) SC_MODE_##x
#define SC_PORT_Work GDKHOST_XTASKQUEUE_PORT_WORK
#define SC_PORT_Completion GDKHOST_XTASKQUEUE_PORT_COMPLETION
#define SC_PORT(x) SC_PORT_##x
#define SC_OPV_Begin GDKHOST_XASYNC_OP_BEGIN
#define SC_OPV_DoWork GDKHOST_XASYNC_OP_DO_WORK
#define SC_OPV_GetResult GDKHOST_XASYNC_OP_GET_RESULT
#define SC_OPV_Cancel GDKHOST_XASYNC_OP_CANCEL
#define SC_OPV_Cleanup GDKHOST_XASYNC_OP_CLEANUP
#define SC_OPV(x) SC_OPV_##x
#define SC_IMPL "gdkhost"
#define SC_BADMODE 7u
#define SC_BADPORT 5u
#endif

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

#ifndef E_PENDING
#define E_PENDING ((SC_HR)0x8000000AL)
#endif
#ifndef E_ABORT
#define E_ABORT ((SC_HR)0x80004004L)
#endif
#ifndef E_FAIL
#define E_FAIL ((SC_HR)0x80004005L)
#endif

// ------------------------------------------------------------------ trace
static std::mutex g_mu;
static std::vector<std::string> g_lines;
static const char* g_scn = "";
static DWORD g_main_tid;
static std::atomic<DWORD> g_submitter_tid{0};

static void emit(char kind, const char* fmt, va_list ap)
{
    char buf[512];
    vsnprintf(buf, sizeof buf, fmt, ap);
    std::lock_guard<std::mutex> lk(g_mu);
    g_lines.push_back(std::string(1, kind) + " " + g_scn + " " + buf);
}
static void EV(const char* fmt, ...) { va_list ap; va_start(ap, fmt); emit('O', fmt, ap); va_end(ap); }
static void EVU(const char* fmt, ...) { va_list ap; va_start(ap, fmt); emit('U', fmt, ap); va_end(ap); }
static void EVX(const char* fmt, ...) { va_list ap; va_start(ap, fmt); emit('X', fmt, ap); va_end(ap); }

static const char* tclass();
// ordered when emitted on the scenario's main thread, unordered otherwise:
// cross-thread interleavings are not guaranteed by the documentation.
static void EVT(const char* fmt, ...)
{
    va_list ap; va_start(ap, fmt);
    emit(GetCurrentThreadId() == g_main_tid ? 'O' : 'U', fmt, ap);
    va_end(ap);
}

static const char* tclass()
{
    DWORD t = GetCurrentThreadId();
    if (t == g_main_tid) return "main";
    if (t == g_submitter_tid.load()) return "submitter";
    return "other";
}

static const char* hrname(SC_HR hr)
{
    static thread_local char b[32];
    switch ((unsigned long)hr) {
    case 0x00000000UL: return "S_OK";
    case 0x00000001UL: return "S_FALSE";
    case 0x8000000AUL: return "E_PENDING";
    case 0x80004004UL: return "E_ABORT";
    case 0x80004005UL: return "E_FAIL";
    case 0x80070057UL: return "E_INVALIDARG";
    case 0x80004003UL: return "E_POINTER";
    case 0x8007007AUL: return "E_NOT_SUFFICIENT_BUFFER";
    case 0x8000000EUL: return "E_ILLEGAL_METHOD_CALL";
    case 0x80004001UL: return "E_NOTIMPL";
    case 0x8007000EUL: return "E_OUTOFMEMORY";
    case 0x80070006UL: return "E_HANDLE";
    default: snprintf(b, sizeof b, "0x%08lX", (unsigned long)hr); return b;
    }
}

// a counting latch with timeout
struct Latch {
    std::mutex m;
    std::condition_variable cv;
    int n = 0;
    void hit() { { std::lock_guard<std::mutex> l(m); ++n; } cv.notify_all(); }
    bool wait(int count, int ms) {
        std::unique_lock<std::mutex> l(m);
        return cv.wait_for(l, std::chrono::milliseconds(ms), [&] { return n >= count; });
    }
    int get() { std::lock_guard<std::mutex> l(m); return n; }
};

// ------------------------------------------------------------------ callbacks
struct Tag {
    const char* name;
    bool ordered;
    Latch* latch;
    int sleep_ms;
};

static void CALLBACK cb_record(void* ctx, bool canceled)
{
    Tag* t = (Tag*)ctx;
    if (t->sleep_ms) Sleep(t->sleep_ms);
    if (t->ordered) EV("cb %s canceled=%d thread=%s", t->name, canceled ? 1 : 0, tclass());
    else EVU("cb %s canceled=%d thread=%s", t->name, canceled ? 1 : 0, tclass());
    if (t->latch) t->latch->hit();
}

static std::atomic<int> g_concurrent{0};
static std::atomic<int> g_max_concurrent{0};
static void CALLBACK cb_serial(void* ctx, bool canceled)
{
    int c = ++g_concurrent;
    int m = g_max_concurrent.load();
    while (c > m && !g_max_concurrent.compare_exchange_weak(m, c)) {}
    Sleep(2);
    Tag* t = (Tag*)ctx;
    EV("cb %s canceled=%d thread=%s", t->name, canceled ? 1 : 0, tclass() == std::string("main") ? "main" : "pool");
    --g_concurrent;
    if (t->latch) t->latch->hit();
}

struct TermCtx { const char* name; Latch* latch; };
static void CALLBACK cb_terminated(void* ctx)
{
    TermCtx* t = (TermCtx*)ctx;
    EV("terminated %s thread=%s", t->name, tclass());
    if (t->latch) t->latch->hit();
}

static void CALLBACK cb_monitor(void* ctx, XTaskQueueHandle, XTaskQueuePort port)
{
    EV("monitor %s port=%d thread=%s", (const char*)ctx, (int)port, tclass());
}

static int drain(XTaskQueueHandle q, XTaskQueuePort port, int max = 100)
{
    int n = 0;
    while (n < max && XTaskQueueDispatch(q, port, 0)) ++n;
    return n;
}

// ------------------------------------------------------------------ scenarios
static void s_create_invalid()
{
    XTaskQueueHandle q = nullptr;
    SC_HR hr = XTaskQueueCreate(SC_BADMODE, SC_MODE(Manual), &q);
    EV("create(bad,manual) %s", hrname(hr));
    if (SUCCEEDED(hr) && q) XTaskQueueCloseHandle(q);
    q = nullptr;
    hr = XTaskQueueCreate(SC_MODE(Manual), SC_BADMODE, &q);
    EV("create(manual,bad) %s", hrname(hr));
    if (SUCCEEDED(hr) && q) XTaskQueueCloseHandle(q);
    hr = XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    EV("create(manual,manual) %s nonnull=%d", hrname(hr), q != nullptr);
    XTaskQueueCloseHandle(q);
}

static void s_manual_fifo()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag t[5] = {{"a", true}, {"b", true}, {"c", true}, {"d", true}, {"e", true}};
    for (auto& x : t) EV("submit %s %s", x.name, hrname(XTaskQueueSubmitCallback(q, SC_PORT(Work), &x, cb_record)));
    EV("dispatch completion(empty)=%d", (int)XTaskQueueDispatch(q, SC_PORT(Completion), 0));
    for (int i = 0; i < 6; ++i) EV("dispatch work=%d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    XTaskQueueCloseHandle(q);
}

static void s_manual_ports_independent()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag a{"w1", true}, b{"c1", true}, c{"w2", true}, d{"c2", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    XTaskQueueSubmitCallback(q, SC_PORT(Completion), &b, cb_record);
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &c, cb_record);
    XTaskQueueSubmitCallback(q, SC_PORT(Completion), &d, cb_record);
    EV("completion drained %d", drain(q, SC_PORT(Completion)));
    EV("work drained %d", drain(q, SC_PORT(Work)));
    XTaskQueueCloseHandle(q);
}

static void s_manual_dispatch_timeout()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    DWORD t0 = GetTickCount();
    bool r = XTaskQueueDispatch(q, SC_PORT(Work), 40);
    DWORD dt = GetTickCount() - t0;
    EV("dispatch(40ms, empty)=%d waited>=30ms=%d", (int)r, dt >= 30);
    XTaskQueueCloseHandle(q);
}

struct SubmitLater { XTaskQueueHandle q; XTaskQueuePort port; int delay; Tag* tag; };
static DWORD WINAPI th_submit_later(void* p)
{
    SubmitLater* s = (SubmitLater*)p;
    Sleep(s->delay);
    XTaskQueueSubmitCallback(s->q, s->port, s->tag, cb_record);
    return 0;
}

static void s_manual_dispatch_wakes()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag t{"late", true};
    SubmitLater sl{q, SC_PORT(Work), 30, &t};
    HANDLE th = CreateThread(nullptr, 0, th_submit_later, &sl, 0, nullptr);
    bool r = XTaskQueueDispatch(q, SC_PORT(Work), 3000);
    EV("dispatch(wait)=%d", (int)r);
    WaitForSingleObject(th, 5000);
    CloseHandle(th);
    XTaskQueueCloseHandle(q);
}

static void s_immediate_inline()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Immediate), SC_MODE(Immediate), &q);
    Tag a{"w", true}, b{"c", true};
    EV("before");
    SC_HR hr = XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    EV("after work submit %s", hrname(hr));
    hr = XTaskQueueSubmitCallback(q, SC_PORT(Completion), &b, cb_record);
    EV("after completion submit %s", hrname(hr));
    EV("dispatch immediate port=%d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    XTaskQueueCloseHandle(q);
}

struct ImmTh { XTaskQueueHandle q; Tag* tag; };
static DWORD WINAPI th_imm(void* p)
{
    ImmTh* s = (ImmTh*)p;
    g_submitter_tid = GetCurrentThreadId();
    XTaskQueueSubmitCallback(s->q, SC_PORT(Work), s->tag, cb_record);
    EV("worker submit returned");
    return 0;
}

static void s_immediate_other_thread()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Immediate), SC_MODE(Immediate), &q);
    Tag a{"w", true};
    ImmTh it{q, &a};
    HANDLE th = CreateThread(nullptr, 0, th_imm, &it, 0, nullptr);
    WaitForSingleObject(th, 5000);
    CloseHandle(th);
    g_submitter_tid = 0;
    XTaskQueueCloseHandle(q);
}

static void s_threadpool_offthread()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    Latch l;
    Tag t[8] = {{"0", false, &l}, {"1", false, &l}, {"2", false, &l}, {"3", false, &l},
                {"4", false, &l}, {"5", false, &l}, {"6", false, &l}, {"7", false, &l}};
    for (int i = 0; i < 8; ++i)
        EV("submit %s", hrname(XTaskQueueSubmitCallback(q, i & 1 ? SC_PORT(Completion) : SC_PORT(Work), &t[i], cb_record)));
    EV("all ran=%d", (int)l.wait(8, 5000));
    XTaskQueueTerminate(q, true, nullptr, nullptr);
    XTaskQueueCloseHandle(q);
}

static void s_serialized()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(SerializedThreadPool), SC_MODE(SerializedThreadPool), &q);
    Latch l;
    static const char* names[12] = {"s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11"};
    Tag t[12];
    g_concurrent = 0; g_max_concurrent = 0;
    for (int i = 0; i < 12; ++i) { t[i] = Tag{names[i], true, &l}; XTaskQueueSubmitCallback(q, SC_PORT(Work), &t[i], cb_serial); }
    EV("all ran=%d", (int)l.wait(12, 5000));
    EV("max concurrent=%d", g_max_concurrent.load());
    XTaskQueueTerminate(q, true, nullptr, nullptr);
    XTaskQueueCloseHandle(q);
}

static void s_delayed_manual()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag d{"delayed", true}, n{"now", true};
    EV("submit delayed %s", hrname(XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 60, &d, cb_record)));
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &n, cb_record);
    EV("drained early %d", drain(q, SC_PORT(Work)));
    Sleep(150);
    EV("drained late %d", drain(q, SC_PORT(Work)));
    XTaskQueueCloseHandle(q);
}

static void s_delayed_order()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag a{"d90", true}, b{"d20", true}, c{"d50", true};
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 90, &a, cb_record);
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 20, &b, cb_record);
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 50, &c, cb_record);
    Sleep(250);
    EV("drained %d", drain(q, SC_PORT(Work)));
    XTaskQueueCloseHandle(q);
}

static void s_delayed_threadpool()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    Latch l;
    Tag d{"delayed", true, &l};
    DWORD t0 = GetTickCount();
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 50, &d, cb_record);
    EV("ran=%d", (int)l.wait(1, 3000));
    EV("elapsed>=40=%d", (GetTickCount() - t0) >= 40);
    XTaskQueueTerminate(q, true, nullptr, nullptr);
    XTaskQueueCloseHandle(q);
}

static void s_delayed_immediate()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Immediate), SC_MODE(Immediate), &q);
    Latch l;
    Tag d{"delayed", true, &l};
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 30, &d, cb_record);
    EV("after submit ran=%d", l.get());
    EV("ran=%d", (int)l.wait(1, 3000));
    XTaskQueueCloseHandle(q);
}

static void s_monitor_manual()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    XTaskQueueRegistrationToken tok{};
    EV("register %s", hrname(XTaskQueueRegisterMonitor(q, (void*)"m", cb_monitor, &tok)));
    Tag a{"w", true}, b{"c", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    EV("after work submit");
    XTaskQueueSubmitCallback(q, SC_PORT(Completion), &b, cb_record);
    EV("after completion submit");
    drain(q, SC_PORT(Work));
    drain(q, SC_PORT(Completion));
    XTaskQueueUnregisterMonitor(q, tok);
    Tag c{"after-unregister", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &c, cb_record);
    drain(q, SC_PORT(Work));
    XTaskQueueCloseHandle(q);
}

static void s_monitor_delayed()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    XTaskQueueRegistrationToken tok{};
    XTaskQueueRegisterMonitor(q, (void*)"m", cb_monitor, &tok);
    Tag a{"d", true};
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 40, &a, cb_record);
    EV("submitted");
    Sleep(150);
    EV("slept");
    drain(q, SC_PORT(Work));
    XTaskQueueUnregisterMonitor(q, tok);
    XTaskQueueCloseHandle(q);
}

static void s_monitor_two()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    XTaskQueueRegistrationToken t1{}, t2{};
    XTaskQueueRegisterMonitor(q, (void*)"m1", cb_monitor, &t1);
    XTaskQueueRegisterMonitor(q, (void*)"m2", cb_monitor, &t2);
    EVX("tokens distinct=%d", t1.token != t2.token);
    Tag a{"w", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    // the order two monitors fire in is not documented
    drain(q, SC_PORT(Work));
    XTaskQueueUnregisterMonitor(q, t1);
    Tag b{"w2", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &b, cb_record);
    drain(q, SC_PORT(Work));
    XTaskQueueUnregisterMonitor(q, t2);
    XTaskQueueCloseHandle(q);
}

static void s_monitor_threadpool()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    XTaskQueueRegistrationToken tok{};
    XTaskQueueRegisterMonitor(q, (void*)"m", cb_monitor, &tok);
    Latch l;
    Tag a{"w", false, &l};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    EV("ran=%d", (int)l.wait(1, 3000));
    XTaskQueueUnregisterMonitor(q, tok);
    XTaskQueueTerminate(q, true, nullptr, nullptr);
    XTaskQueueCloseHandle(q);
}

static void s_terminate_manual()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag a{"w1", true}, b{"c1", true}, c{"w2", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    XTaskQueueSubmitCallback(q, SC_PORT(Completion), &b, cb_record);
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &c, cb_record);
    TermCtx tc{"q", nullptr};
    EV("terminate %s", hrname(XTaskQueueTerminate(q, false, &tc, cb_terminated)));
    Tag d{"late", true};
    EV("submit after terminate %s", hrname(XTaskQueueSubmitCallback(q, SC_PORT(Work), &d, cb_record)));
    EV("work drained %d", drain(q, SC_PORT(Work)));
    EV("completion drained %d", drain(q, SC_PORT(Completion)));
    EV("work drained again %d", drain(q, SC_PORT(Work)));
    XTaskQueueCloseHandle(q);
}

static void s_terminate_manual_order_completion_first()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag a{"w1", true}, b{"c1", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    XTaskQueueSubmitCallback(q, SC_PORT(Completion), &b, cb_record);
    TermCtx tc{"q", nullptr};
    XTaskQueueTerminate(q, false, &tc, cb_terminated);
    EV("completion drained %d", drain(q, SC_PORT(Completion)));
    EV("work drained %d", drain(q, SC_PORT(Work)));
    EV("completion drained again %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_terminate_wait_threadpool()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    Latch l;
    Tag d{"delayed", true, &l};
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 2000, &d, cb_record);
    TermCtx tc{"q", nullptr};
    DWORD t0 = GetTickCount();
    EV("terminate(wait) %s", hrname(XTaskQueueTerminate(q, true, &tc, cb_terminated)));
    EV("returned before delay=%d", (GetTickCount() - t0) < 1500);
    Tag e{"late", true};
    EV("submit after %s", hrname(XTaskQueueSubmitCallback(q, SC_PORT(Work), &e, cb_record)));
    XTaskQueueCloseHandle(q);
}

static void s_terminate_twice()
{
    static Latch l;
    static TermCtx tc1{"first", &l}, tc2{"second", &l};
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    EV("first %s", hrname(XTaskQueueTerminate(q, true, &tc1, cb_terminated)));
    SC_HR hr = XTaskQueueTerminate(q, true, &tc2, cb_terminated);
    EV("second %s", hrname(hr));
    EVX("callbacks seen at return=%d", l.get());
    EV("both callbacks=%d", (int)l.wait(2, 2000));
    XTaskQueueCloseHandle(q);
}

static void s_terminate_immediate()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Immediate), SC_MODE(Immediate), &q);
    TermCtx tc{"q", nullptr};
    EV("terminate %s", hrname(XTaskQueueTerminate(q, false, &tc, cb_terminated)));
    EV("after terminate");
    XTaskQueueCloseHandle(q);
}

static void s_terminate_serialized_pending()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(SerializedThreadPool), SC_MODE(SerializedThreadPool), &q);
    Latch l;
    Tag blocker{"blocker", true, &l, 150};
    Tag t2{"queued", true, &l};
    g_concurrent = 0; g_max_concurrent = 0;
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &blocker, cb_serial);
    Sleep(30);
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &t2, cb_serial);
    TermCtx tc{"q", nullptr};
    EV("terminate(wait) %s", hrname(XTaskQueueTerminate(q, true, &tc, cb_terminated)));
    EV("count=%d", l.get());
    XTaskQueueCloseHandle(q);
}

static void s_close_with_duplicate()
{
    XTaskQueueHandle q, d = nullptr;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    EV("dup %s", hrname(XTaskQueueDuplicateHandle(q, &d)));
    Tag a{"via-orig", true}, b{"via-dup", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    XTaskQueueCloseHandle(q);
    EV("submit via dup after closing orig %s", hrname(XTaskQueueSubmitCallback(d, SC_PORT(Work), &b, cb_record)));
    EV("drained via dup %d", drain(d, SC_PORT(Work)));
    XTaskQueueCloseHandle(d);
}

static void s_duplicate_chain()
{
    XTaskQueueHandle q, d1 = nullptr, d2 = nullptr;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    EV("dup1 %s", hrname(XTaskQueueDuplicateHandle(q, &d1)));
    EV("dup2(of dup1) %s", hrname(XTaskQueueDuplicateHandle(d1, &d2)));
    Tag a{"via-d1", true}, b{"via-d2", true};
    XTaskQueueSubmitCallback(d1, SC_PORT(Work), &a, cb_record);
    XTaskQueueCloseHandle(d1);
    XTaskQueueSubmitCallback(d2, SC_PORT(Work), &b, cb_record);
    XTaskQueueCloseHandle(q);
    EV("drained via d2 %d", drain(d2, SC_PORT(Work)));
    TermCtx tc{"d2", nullptr};
    EV("terminate via d2 %s", hrname(XTaskQueueTerminate(d2, false, &tc, cb_terminated)));
    EV("work %d", (int)XTaskQueueDispatch(d2, SC_PORT(Work), 0));
    EV("completion %d", (int)XTaskQueueDispatch(d2, SC_PORT(Completion), 0));
    EV("work %d", (int)XTaskQueueDispatch(d2, SC_PORT(Work), 0));
    XTaskQueueCloseHandle(d2);
}

static void s_terminate_manual_empty()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    TermCtx tc{"q", nullptr};
    EV("terminate %s", hrname(XTaskQueueTerminate(q, false, &tc, cb_terminated)));
    EV("work %d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    EV("completion %d", (int)XTaskQueueDispatch(q, SC_PORT(Completion), 0));
    EV("work %d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    EV("completion %d", (int)XTaskQueueDispatch(q, SC_PORT(Completion), 0));
    XTaskQueueCloseHandle(q);
}

static void s_terminate_manual_stepwise()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag a{"w1", true}, b{"c1", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    XTaskQueueSubmitCallback(q, SC_PORT(Completion), &b, cb_record);
    TermCtx tc{"q", nullptr};
    XTaskQueueTerminate(q, false, &tc, cb_terminated);
    EV("work %d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    EV("work %d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    EV("completion %d", (int)XTaskQueueDispatch(q, SC_PORT(Completion), 0));
    EV("completion %d", (int)XTaskQueueDispatch(q, SC_PORT(Completion), 0));
    EV("work %d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    XTaskQueueCloseHandle(q);
}

static void s_terminate_manual_delayed()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    Tag a{"delayed", true};
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 5000, &a, cb_record);
    TermCtx tc{"q", nullptr};
    XTaskQueueTerminate(q, false, &tc, cb_terminated);
    EV("work %d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    EV("completion %d", (int)XTaskQueueDispatch(q, SC_PORT(Completion), 0));
    EV("work %d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    XTaskQueueCloseHandle(q);
}

static void s_composite_shares_ports()
{
    XTaskQueueHandle base, comp = nullptr;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &base);
    XTaskQueuePortHandle wp = nullptr, cp = nullptr;
    EV("getport work %s", hrname(XTaskQueueGetPort(base, SC_PORT(Work), &wp)));
    EV("getport completion %s", hrname(XTaskQueueGetPort(base, SC_PORT(Completion), &cp)));
    EV("composite %s", hrname(XTaskQueueCreateComposite(wp, cp, &comp)));
    Tag a{"base1", true}, b{"comp1", true}, c{"base2", true}, d{"compC", true};
    XTaskQueueSubmitCallback(base, SC_PORT(Work), &a, cb_record);
    XTaskQueueSubmitCallback(comp, SC_PORT(Work), &b, cb_record);
    XTaskQueueSubmitCallback(base, SC_PORT(Work), &c, cb_record);
    XTaskQueueSubmitCallback(comp, SC_PORT(Completion), &d, cb_record);
    EV("drain base work %d", drain(base, SC_PORT(Work)));
    EV("drain comp completion %d", drain(comp, SC_PORT(Completion)));
    XTaskQueueCloseHandle(comp);
    XTaskQueueCloseHandle(base);
}

static void s_composite_terminate_isolated()
{
    XTaskQueueHandle base, comp = nullptr;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &base);
    XTaskQueuePortHandle wp, cp;
    XTaskQueueGetPort(base, SC_PORT(Work), &wp);
    XTaskQueueGetPort(base, SC_PORT(Completion), &cp);
    XTaskQueueCreateComposite(wp, cp, &comp);
    Tag a{"base1", true}, b{"comp1", true}, c{"base2", true};
    XTaskQueueSubmitCallback(base, SC_PORT(Work), &a, cb_record);
    XTaskQueueSubmitCallback(comp, SC_PORT(Work), &b, cb_record);
    XTaskQueueSubmitCallback(base, SC_PORT(Work), &c, cb_record);
    TermCtx tc{"comp", nullptr};
    EV("terminate comp %s", hrname(XTaskQueueTerminate(comp, false, &tc, cb_terminated)));
    Tag d{"comp-late", true}, e{"base-late", true};
    EV("submit comp after %s", hrname(XTaskQueueSubmitCallback(comp, SC_PORT(Work), &d, cb_record)));
    EV("submit base after %s", hrname(XTaskQueueSubmitCallback(base, SC_PORT(Work), &e, cb_record)));
    EV("drain base work %d", drain(base, SC_PORT(Work)));
    EV("drain base completion %d", drain(base, SC_PORT(Completion)));
    EV("drain base work again %d", drain(base, SC_PORT(Work)));
    XTaskQueueCloseHandle(comp);
    XTaskQueueCloseHandle(base);
}

static void s_base_terminate_affects_composite()
{
    XTaskQueueHandle base, comp = nullptr;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &base);
    XTaskQueuePortHandle wp, cp;
    XTaskQueueGetPort(base, SC_PORT(Work), &wp);
    XTaskQueueGetPort(base, SC_PORT(Completion), &cp);
    XTaskQueueCreateComposite(wp, cp, &comp);
    EV("terminate base %s", hrname(XTaskQueueTerminate(base, true, nullptr, nullptr)));
    Tag d{"comp-late", true};
    EV("submit comp after base terminated %s", hrname(XTaskQueueSubmitCallback(comp, SC_PORT(Work), &d, cb_record)));
    Sleep(50);
    XTaskQueueCloseHandle(comp);
    XTaskQueueCloseHandle(base);
}

static void s_composite_mixed()
{
    XTaskQueueHandle a, b, comp = nullptr;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &a);
    XTaskQueueCreate(SC_MODE(Immediate), SC_MODE(Immediate), &b);
    XTaskQueuePortHandle wp, cp;
    XTaskQueueGetPort(a, SC_PORT(Work), &wp);
    XTaskQueueGetPort(b, SC_PORT(Completion), &cp);
    EV("composite %s", hrname(XTaskQueueCreateComposite(wp, cp, &comp)));
    Tag w{"w", true}, c{"c", true};
    XTaskQueueSubmitCallback(comp, SC_PORT(Completion), &c, cb_record);
    EV("after completion submit");
    XTaskQueueSubmitCallback(comp, SC_PORT(Work), &w, cb_record);
    EV("after work submit");
    EV("drain a work %d", drain(a, SC_PORT(Work)));
    XTaskQueueCloseHandle(comp);
    XTaskQueueCloseHandle(b);
    XTaskQueueCloseHandle(a);
}

static void s_getport_invalid()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    XTaskQueuePortHandle p = nullptr;
    EV("getport(bad) %s", hrname(XTaskQueueGetPort(q, SC_BADPORT, &p)));
    Tag t{"x", true};
    EV("submit(bad port) %s", hrname(XTaskQueueSubmitCallback(q, SC_BADPORT, &t, cb_record)));
    XTaskQueueCloseHandle(q);
}

static void AsyncCtx_fwd_run_null_queue();

static void s_process_queue_default()
{
    XTaskQueueHandle pq = nullptr;
    bool r = XTaskQueueGetCurrentProcessTaskQueue(&pq);
    EV("get=%d nonnull=%d", (int)r, pq != nullptr);
    Latch l;
    Tag t{"via-process-queue", true, &l};
    // XTaskQueueSubmitCallback(nullptr, ...) is not exercised: the oracle
    // dereferences a null queue there.
    EV("submit(pq) %s", hrname(XTaskQueueSubmitCallback(pq, SC_PORT(Work), &t, cb_record)));
    EV("ran=%d", (int)l.wait(1, 3000));
    if (pq) XTaskQueueCloseHandle(pq);
}

static void s_process_queue_set_null()
{
    XTaskQueueHandle saved = nullptr;
    XTaskQueueGetCurrentProcessTaskQueue(&saved);
    XTaskQueueSetCurrentProcessTaskQueue(nullptr);
    XTaskQueueHandle pq = nullptr;
    bool r = XTaskQueueGetCurrentProcessTaskQueue(&pq);
    EV("get after set(null)=%d nonnull=%d", (int)r, pq != nullptr);
    AsyncCtx_fwd_run_null_queue();
    XTaskQueueSetCurrentProcessTaskQueue(saved);
    if (saved) XTaskQueueCloseHandle(saved);
    r = XTaskQueueGetCurrentProcessTaskQueue(&pq);
    EV("restored get=%d", (int)r);
    if (pq) XTaskQueueCloseHandle(pq);
}

static void s_process_queue_set_manual()
{
    XTaskQueueHandle saved = nullptr, m;
    XTaskQueueGetCurrentProcessTaskQueue(&saved);
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &m);
    XTaskQueueSetCurrentProcessTaskQueue(m);
    AsyncCtx_fwd_run_null_queue();
    EV("drain manual work %d", drain(m, SC_PORT(Work)));
    EV("drain manual completion %d", drain(m, SC_PORT(Completion)));
    XTaskQueueHandle pq = nullptr;
    XTaskQueueGetCurrentProcessTaskQueue(&pq);
    Tag u{"via-get", true};
    XTaskQueueSubmitCallback(pq, SC_PORT(Work), &u, cb_record);
    EV("drain manual again %d", drain(m, SC_PORT(Work)));
    if (pq) XTaskQueueCloseHandle(pq);
    XTaskQueueSetCurrentProcessTaskQueue(saved);
    if (saved) XTaskQueueCloseHandle(saved);
    XTaskQueueCloseHandle(m);
}

static void s_waiter_basic()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    HANDLE ev = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    Tag t{"waiter", true};
    XTaskQueueRegistrationToken tok{};
    EV("register %s", hrname(XTaskQueueRegisterWaiter(q, SC_PORT(Work), ev, &t, cb_record, &tok)));
    EV("drain before signal %d", drain(q, SC_PORT(Work)));
    SetEvent(ev);
    EV("dispatch after signal=%d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 2000));
    SetEvent(ev);
    EV("dispatch after 2nd signal=%d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 300));
    XTaskQueueUnregisterWaiter(q, tok);
    SetEvent(ev);
    EV("dispatch after unregister=%d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 150));
    CloseHandle(ev);
    XTaskQueueCloseHandle(q);
}

static void s_waiter_threadpool()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    HANDLE ev = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    Latch l;
    Tag t{"waiter", true, &l};
    XTaskQueueRegistrationToken tok{};
    XTaskQueueRegisterWaiter(q, SC_PORT(Completion), ev, &t, cb_record, &tok);
    SetEvent(ev);
    EV("ran=%d", (int)l.wait(1, 3000));
    XTaskQueueUnregisterWaiter(q, tok);
    CloseHandle(ev);
    XTaskQueueTerminate(q, true, nullptr, nullptr);
    XTaskQueueCloseHandle(q);
}

// ------------------------------------------------------------------ XAsync
struct AsyncCtx {
    const char* name;
    int dowork_calls = 0;
    int pending_dowork = 0;     // DoWork returns E_PENDING this many times
    SC_HR dowork_result = S_OK;
    size_t result_size = 0;
    SC_HR begin_result = S_OK;
    bool begin_schedules = true;
    uint32_t schedule_delay = 0;
    bool complete_in_begin = false;
    bool reschedule = false;
    bool return_ok_after_complete = false;
    bool complete_on_cancel = false;
    int getresult_in_callback = 0;   // 1: small then exact, 2: wrong identity then exact
    Latch done;
    Latch cleanup;
};

static SC_HR CALLBACK provider(SC_OP op, const XAsyncProviderData* data)
{
    AsyncCtx* c = (AsyncCtx*)data->context;
    switch (op) {
    case SC_OPV(Begin):
        EVT("op Begin thread=%s", tclass());
        if (c->complete_in_begin) {
            XAsyncComplete(data->async, S_OK, c->result_size);
            return S_OK;
        }
        if (FAILED(c->begin_result)) return c->begin_result;
        return c->begin_schedules ? XAsyncSchedule(data->async, c->schedule_delay) : S_OK;
    case SC_OPV(DoWork):
        ++c->dowork_calls;
        EVT("op DoWork #%d thread=%s status=%s", c->dowork_calls, tclass(), hrname(XAsyncGetStatus(data->async, false)));
        if (c->pending_dowork > 0) {
            --c->pending_dowork;
            if (c->reschedule) {
                EVT("reschedule %s", hrname(XAsyncSchedule(data->async, 0)));
            }
            return E_PENDING;
        }
        if (SUCCEEDED(c->dowork_result)) {
            // documented provider pattern: complete, then report "pending"
            // so the library does not complete a second time
            XAsyncComplete(data->async, c->dowork_result, c->result_size);
            return c->return_ok_after_complete ? S_OK : E_PENDING;
        }
        return c->dowork_result;
    case SC_OPV(GetResult):
        EVT("op GetResult bufferSize=%u thread=%s", (unsigned)data->bufferSize, tclass());
        if (data->buffer && data->bufferSize) memset(data->buffer, 0x5A, data->bufferSize);
        return S_OK;
    case SC_OPV(Cancel):
        EVT("op Cancel thread=%s", tclass());
        if (c->complete_on_cancel) XAsyncComplete(data->async, E_ABORT, 0);
        return S_OK;
    case SC_OPV(Cleanup):
        EVT("op Cleanup thread=%s", tclass());
        c->cleanup.hit();
        return S_OK;
    }
    return E_FAIL;
}

static const int kIdentity = 0;
static const int kOtherIdentity = 0;

static void CALLBACK completion(XAsyncBlock* ab)
{
    AsyncCtx* c = (AsyncCtx*)ab->context;
    size_t sz = 0;
    SC_HR st = XAsyncGetStatus(ab, false);
    SC_HR rs = XAsyncGetResultSize(ab, &sz);
    EVT("completion %s status=%s resultsize=%s/%u thread=%s", c->name, hrname(st), hrname(rs), (unsigned)sz, tclass());
    if (c->getresult_in_callback) {
        unsigned char small[4], big[64];
        size_t used = 0;
        if (c->getresult_in_callback == 1)
            EVT("  in-callback getresult(small) %s", hrname(XAsyncGetResult(ab, &kIdentity, sizeof small, small, &used)));
        else
            EVT("  in-callback getresult(wrong identity) %s", hrname(XAsyncGetResult(ab, &kOtherIdentity, sizeof big, big, &used)));
        used = 0;
        big[0] = 0;
        SC_HR hr = XAsyncGetResult(ab, &kIdentity, c->result_size, big, &used);
        EVT("  in-callback getresult %s used=%u byte=%02x", hrname(hr), (unsigned)used, big[0]);
    }
    c->done.hit();
}

static SC_HR CALLBACK work_ok(XAsyncBlock* ab);
static SC_HR CALLBACK work_ok_fwd(XAsyncBlock* ab) { return work_ok(ab); }

static void s_async_provider_manual()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "p"; c.result_size = 16; c.getresult_in_callback = 1;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    EV("begin %s", hrname(XAsyncBegin(&ab, &c, &kIdentity, "s_async_provider_manual", provider)));
    EV("status %s", hrname(XAsyncGetStatus(&ab, false)));
    size_t sz = 99;
    EV("resultsize while pending %s", hrname(XAsyncGetResultSize(&ab, &sz)));
    unsigned char big[16];
    size_t used = 0;
    EV("getresult while pending %s", hrname(XAsyncGetResult(&ab, &kIdentity, sizeof big, big, &used)));
    EV("drain completion(early) %d", drain(q, SC_PORT(Completion)));
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("status after work %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    EV("getresult after callback %s", hrname(XAsyncGetResult(&ab, &kIdentity, sizeof big, big, &used)));
    EV("status at end %s", hrname(XAsyncGetStatus(&ab, false)));
    XTaskQueueCloseHandle(q);
}

static void s_async_getresult_wrong_identity()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "wrongid"; c.result_size = 16; c.getresult_in_callback = 2;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "wrongid", provider);
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_result_not_taken()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "nottaken"; c.result_size = 16;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "nottaken", provider);
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    unsigned char big[16]; size_t used = 0;
    EV("getresult after callback %s", hrname(XAsyncGetResult(&ab, &kIdentity, sizeof big, big, &used)));
    XTaskQueueCloseHandle(q);
}

static void s_async_dowork_return_ok()
{
    // undocumented corner: DoWork calls XAsyncComplete and returns S_OK
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "retok"; c.return_ok_after_complete = true;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "retok", provider);
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_cancel_completes()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "cancelc"; c.pending_dowork = 100; c.complete_on_cancel = true;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "cancelc", provider);
    drain(q, SC_PORT(Work));
    XAsyncCancel(&ab);
    EV("status after cancel %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_run_cancel()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "runcancel";
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncRun(&ab, work_ok_fwd);
    XAsyncCancel(&ab);
    EV("status after cancel %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    EV("status %s", hrname(XAsyncGetStatus(&ab, false)));
    XTaskQueueCloseHandle(q);
}

static void s_async_zero_size_cleanup()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "z"; c.result_size = 0;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "zero", provider);
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    size_t used = 7;
    { SC_HR hr = XAsyncGetResult(&ab, &kIdentity, 0, nullptr, &used);
      EV("getresult(null buffer) %s used=%u", hrname(hr), (unsigned)used); }
    XTaskQueueCloseHandle(q);
}

static void s_async_dowork_fails()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "f"; c.dowork_result = E_FAIL;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "fails", provider);
    drain(q, SC_PORT(Work));
    EV("status %s", hrname(XAsyncGetStatus(&ab, false)));
    drain(q, SC_PORT(Completion));
    size_t sz = 5;
    EV("resultsize %s", hrname(XAsyncGetResultSize(&ab, &sz)));
    unsigned char b[4]; size_t used;
    EV("getresult %s", hrname(XAsyncGetResult(&ab, &kIdentity, sizeof b, b, &used)));
    XTaskQueueCloseHandle(q);
}

static void s_async_pending_complete_later()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "later"; c.pending_dowork = 1;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "later", provider);
    drain(q, SC_PORT(Work));
    EV("status after pending dowork %s", hrname(XAsyncGetStatus(&ab, false)));
    XAsyncComplete(&ab, S_OK, 0);
    EV("status after complete %s", hrname(XAsyncGetStatus(&ab, false)));
    XAsyncComplete(&ab, E_FAIL, 0);
    EV("status after 2nd complete %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_cancel()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "cancel"; c.pending_dowork = 100;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "cancel", provider);
    drain(q, SC_PORT(Work));
    XAsyncCancel(&ab);
    EV("status after cancel %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XAsyncCancel(&ab);
    EV("cancel after completion: status %s", hrname(XAsyncGetStatus(&ab, false)));
    XTaskQueueCloseHandle(q);
}

static void s_async_cancel_before_work()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "cancel0";
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "cancel0", provider);
    XAsyncCancel(&ab);
    EV("status after cancel %s", hrname(XAsyncGetStatus(&ab, false)));
    { int n = drain(q, SC_PORT(Work)); EV("drain work %d dowork=%d", n, c.dowork_calls); }
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_begin_fails()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "beginfail"; c.begin_result = E_FAIL;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    EV("begin %s", hrname(XAsyncBegin(&ab, &c, &kIdentity, "beginfail", provider)));
    EV("status %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_complete_in_begin()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "inbegin"; c.complete_in_begin = true;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    EV("begin %s", hrname(XAsyncBegin(&ab, &c, &kIdentity, "inbegin", provider)));
    EV("status %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_nested_schedule()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "nested"; c.pending_dowork = 2; c.reschedule = true;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "nested", provider);
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_delayed_schedule()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "delayed"; c.schedule_delay = 60;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "delayed", provider);
    EV("drain work early %d", drain(q, SC_PORT(Work)));
    Sleep(150);
    EV("drain work late %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static SC_HR CALLBACK work_ok(XAsyncBlock* ab)
{
    EV("work thread=%s status=%s", tclass(), hrname(XAsyncGetStatus(ab, false)));
    return S_OK;
}
static void CALLBACK completion_simple(XAsyncBlock* ab)
{
    EV("completion(simple) status=%s thread=%s", hrname(XAsyncGetStatus(ab, false)), tclass());
}

static XAsyncBlock g_nullq_block;
static void AsyncCtx_fwd_run_null_queue()
{
    memset(&g_nullq_block, 0, sizeof g_nullq_block);
    g_nullq_block.callback = completion_simple;
    EV("run(null queue) %s", hrname(XAsyncRun(&g_nullq_block, work_ok)));
}

static SC_HR CALLBACK work_fail(XAsyncBlock*)
{
    EV("work(fail) thread=%s", tclass());
    return E_FAIL;
}

static void s_async_run_manual()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c; c.name = "run";
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    EV("run %s", hrname(XAsyncRun(&ab, work_ok)));
    EV("status %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("drain completion(early) %d", drain(q, SC_PORT(Completion)));
    EV("drain work %d", drain(q, SC_PORT(Work)));
    EV("drain completion %d", drain(q, SC_PORT(Completion)));
    XTaskQueueCloseHandle(q);
}

static void s_async_run_fail_threadpool()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    AsyncCtx c; c.name = "runfail";
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    EV("run %s", hrname(XAsyncRun(&ab, work_fail)));
    EV("wait status %s", hrname(XAsyncGetStatus(&ab, true)));
    EV("completion ran=%d", (int)c.done.wait(1, 3000));
    XTaskQueueTerminate(q, true, nullptr, nullptr);
    XTaskQueueCloseHandle(q);
}

static void s_async_run_immediate()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Immediate), SC_MODE(Immediate), &q);
    AsyncCtx c; c.name = "runimm";
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    EV("run %s", hrname(XAsyncRun(&ab, work_ok)));
    EV("status %s", hrname(XAsyncGetStatus(&ab, false)));
    XTaskQueueCloseHandle(q);
}

static void s_async_null_queue()
{
    AsyncCtx c; c.name = "nullq";
    XAsyncBlock ab{}; ab.queue = nullptr; ab.context = &c; ab.callback = completion;
    EV("run %s", hrname(XAsyncRun(&ab, work_ok)));
    EV("wait status %s", hrname(XAsyncGetStatus(&ab, true)));
    EV("completion ran=%d", (int)c.done.wait(1, 3000));
}

static void s_async_no_callback_wait()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    AsyncCtx c; c.name = "nocb"; c.result_size = 8;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = nullptr;
    XAsyncBegin(&ab, &c, &kIdentity, "nocb", provider);
    EV("wait status %s", hrname(XAsyncGetStatus(&ab, true)));
    size_t sz = 0;
    SC_HR rs0 = XAsyncGetResultSize(&ab, &sz);
    EVX("resultsize immediately after wait %s %u", hrname(rs0), (unsigned)sz);
    Sleep(50);
    sz = 0;
    { SC_HR hr = XAsyncGetResultSize(&ab, &sz); EV("resultsize %s %u", hrname(hr), (unsigned)sz); }
    unsigned char b[8]; size_t used = 0;
    { SC_HR hr = XAsyncGetResult(&ab, &kIdentity, sizeof b, b, &used); EV("getresult %s %u", hrname(hr), (unsigned)used); }
    XTaskQueueTerminate(q, true, nullptr, nullptr);
    XTaskQueueCloseHandle(q);
}

static void s_async_terminate_pending()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    AsyncCtx c; c.name = "term"; c.schedule_delay = 2000;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = completion;
    XAsyncBegin(&ab, &c, &kIdentity, "term", provider);
    TermCtx tc{"q", nullptr};
    EV("terminate(wait) %s", hrname(XTaskQueueTerminate(q, true, &tc, cb_terminated)));
    EV("status after terminate %s", hrname(XAsyncGetStatus(&ab, false)));
    EV("dowork calls %d", c.dowork_calls);
    XTaskQueueCloseHandle(q);
}

static void s_async_reuse_block()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    AsyncCtx c1; c1.name = "first";
    AsyncCtx c2; c2.name = "second";
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c1; ab.callback = completion;
    XAsyncRun(&ab, work_ok);
    drain(q, SC_PORT(Work)); drain(q, SC_PORT(Completion));
    ab.context = &c2;
    EV("second run %s", hrname(XAsyncRun(&ab, work_ok)));
    drain(q, SC_PORT(Work)); drain(q, SC_PORT(Completion));
    XTaskQueueCloseHandle(q);
}

static void s_async_wait_blocks()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    AsyncCtx c; c.name = "waiter"; c.schedule_delay = 40;
    XAsyncBlock ab{}; ab.queue = q; ab.context = &c; ab.callback = nullptr;
    XAsyncBegin(&ab, &c, &kIdentity, "waiter", provider);
    DWORD t0 = GetTickCount();
    EV("wait %s", hrname(XAsyncGetStatus(&ab, true)));
    EV("waited>=30=%d", (GetTickCount() - t0) >= 30);
    XTaskQueueTerminate(q, true, nullptr, nullptr);
    XTaskQueueCloseHandle(q);
}

static void s_async_completion_port_routing()
{
    // work on a manual port of A, completion on a manual port of B
    XTaskQueueHandle a, b, comp;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &a);
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &b);
    XTaskQueuePortHandle wp, cp;
    XTaskQueueGetPort(a, SC_PORT(Work), &wp);
    XTaskQueueGetPort(b, SC_PORT(Completion), &cp);
    XTaskQueueCreateComposite(wp, cp, &comp);
    AsyncCtx c; c.name = "routed";
    XAsyncBlock ab{}; ab.queue = comp; ab.context = &c; ab.callback = completion;
    XAsyncRun(&ab, work_ok);
    EV("a completion %d", drain(a, SC_PORT(Completion)));
    EV("b work %d", drain(b, SC_PORT(Work)));
    EV("a work %d", drain(a, SC_PORT(Work)));
    EV("a completion %d", drain(a, SC_PORT(Completion)));
    EV("b completion %d", drain(b, SC_PORT(Completion)));
    XTaskQueueCloseHandle(comp);
    XTaskQueueCloseHandle(b);
    XTaskQueueCloseHandle(a);
}

static void s_close_last_threadpool_pending()
{
    static Latch l;
    static Tag d{"delayed", true, &l};
    static Tag n{"queued", false, &l, 50};
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(ThreadPool), SC_MODE(ThreadPool), &q);
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &n, cb_record);
    XTaskQueueSubmitDelayedCallback(q, SC_PORT(Work), 200, &d, cb_record);
    XTaskQueueCloseHandle(q);
    EV("closed");
    EV("both callbacks ran within 2s=%d", (int)l.wait(2, 2000));
}

static void s_monitor_immediate()
{
    XTaskQueueHandle q;
    XTaskQueueCreate(SC_MODE(Immediate), SC_MODE(Immediate), &q);
    XTaskQueueRegistrationToken tok{};
    XTaskQueueRegisterMonitor(q, (void*)"m", cb_monitor, &tok);
    Tag a{"w", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    EV("after submit");
    XTaskQueueUnregisterMonitor(q, tok);
    XTaskQueueCloseHandle(q);
}

static void s_dup_terminate_shared()
{
    XTaskQueueHandle q, d = nullptr;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &q);
    XTaskQueueDuplicateHandle(q, &d);
    Tag a{"via-orig", true};
    XTaskQueueSubmitCallback(q, SC_PORT(Work), &a, cb_record);
    TermCtx tc{"dup", nullptr};
    EV("terminate via dup %s", hrname(XTaskQueueTerminate(d, false, &tc, cb_terminated)));
    Tag b{"late", true};
    EV("submit via orig after %s", hrname(XTaskQueueSubmitCallback(q, SC_PORT(Work), &b, cb_record)));
    EV("work %d", (int)XTaskQueueDispatch(q, SC_PORT(Work), 0));
    EV("completion %d", (int)XTaskQueueDispatch(q, SC_PORT(Completion), 0));
    XTaskQueueCloseHandle(d);
    XTaskQueueCloseHandle(q);
}

static void s_composite_same_port_twice()
{
    // libHttpClient builds CreateComposite(workPort, workPort, ...)
    XTaskQueueHandle base, comp = nullptr;
    XTaskQueueCreate(SC_MODE(Manual), SC_MODE(Manual), &base);
    XTaskQueuePortHandle wp;
    XTaskQueueGetPort(base, SC_PORT(Work), &wp);
    EV("composite(work,work) %s", hrname(XTaskQueueCreateComposite(wp, wp, &comp)));
    Tag a{"w", true}, b{"c-on-work-port", true};
    XTaskQueueSubmitCallback(comp, SC_PORT(Work), &a, cb_record);
    XTaskQueueSubmitCallback(comp, SC_PORT(Completion), &b, cb_record);
    EV("base completion %d", drain(base, SC_PORT(Completion)));
    EV("base work %d", drain(base, SC_PORT(Work)));
    TermCtx tc{"comp", nullptr};
    XTaskQueueTerminate(comp, false, &tc, cb_terminated);
    EV("base work %d", (int)XTaskQueueDispatch(base, SC_PORT(Work), 0));
    EV("base work %d", (int)XTaskQueueDispatch(base, SC_PORT(Work), 0));
    XTaskQueueCloseHandle(comp);
    XTaskQueueCloseHandle(base);
}

// ------------------------------------------------------------------ table
struct Scn { const char* name; void (*fn)(); };
static const Scn kScenarios[] = {
    {"create_invalid", s_create_invalid},
    {"manual_fifo", s_manual_fifo},
    {"manual_ports_independent", s_manual_ports_independent},
    {"manual_dispatch_timeout", s_manual_dispatch_timeout},
    {"manual_dispatch_wakes", s_manual_dispatch_wakes},
    {"immediate_inline", s_immediate_inline},
    {"immediate_other_thread", s_immediate_other_thread},
    {"threadpool_offthread", s_threadpool_offthread},
    {"serialized", s_serialized},
    {"delayed_manual", s_delayed_manual},
    {"delayed_order", s_delayed_order},
    {"delayed_threadpool", s_delayed_threadpool},
    {"delayed_immediate", s_delayed_immediate},
    {"monitor_manual", s_monitor_manual},
    {"monitor_delayed", s_monitor_delayed},
    {"monitor_two", s_monitor_two},
    {"monitor_threadpool", s_monitor_threadpool},
    {"terminate_manual", s_terminate_manual},
    {"terminate_manual_completion_first", s_terminate_manual_order_completion_first},
    {"terminate_wait_threadpool", s_terminate_wait_threadpool},
    {"terminate_twice", s_terminate_twice},
    {"terminate_immediate", s_terminate_immediate},
    {"terminate_serialized_pending", s_terminate_serialized_pending},
    {"close_with_duplicate", s_close_with_duplicate},
    {"duplicate_chain", s_duplicate_chain},
    {"close_last_threadpool_pending", s_close_last_threadpool_pending},
    {"monitor_immediate", s_monitor_immediate},
    {"dup_terminate_shared", s_dup_terminate_shared},
    {"composite_same_port_twice", s_composite_same_port_twice},
    {"terminate_manual_empty", s_terminate_manual_empty},
    {"terminate_manual_stepwise", s_terminate_manual_stepwise},
    {"terminate_manual_delayed", s_terminate_manual_delayed},
    {"composite_shares_ports", s_composite_shares_ports},
    {"composite_terminate_isolated", s_composite_terminate_isolated},
    {"base_terminate_affects_composite", s_base_terminate_affects_composite},
    {"composite_mixed", s_composite_mixed},
    {"getport_invalid", s_getport_invalid},
    {"process_queue_default", s_process_queue_default},
    {"process_queue_set_null", s_process_queue_set_null},
    {"process_queue_set_manual", s_process_queue_set_manual},
    {"waiter_basic", s_waiter_basic},
    {"waiter_threadpool", s_waiter_threadpool},
    {"async_provider_manual", s_async_provider_manual},
    {"async_getresult_wrong_identity", s_async_getresult_wrong_identity},
    {"async_result_not_taken", s_async_result_not_taken},
    {"async_dowork_return_ok", s_async_dowork_return_ok},
    {"async_cancel_completes", s_async_cancel_completes},
    {"async_run_cancel", s_async_run_cancel},
    {"async_zero_size_cleanup", s_async_zero_size_cleanup},
    {"async_dowork_fails", s_async_dowork_fails},
    {"async_pending_complete_later", s_async_pending_complete_later},
    {"async_cancel", s_async_cancel},
    {"async_cancel_before_work", s_async_cancel_before_work},
    {"async_begin_fails", s_async_begin_fails},
    {"async_complete_in_begin", s_async_complete_in_begin},
    {"async_nested_schedule", s_async_nested_schedule},
    {"async_delayed_schedule", s_async_delayed_schedule},
    {"async_run_manual", s_async_run_manual},
    {"async_run_fail_threadpool", s_async_run_fail_threadpool},
    {"async_run_immediate", s_async_run_immediate},
    {"async_null_queue", s_async_null_queue},
    {"async_no_callback_wait", s_async_no_callback_wait},
    {"async_terminate_pending", s_async_terminate_pending},
    {"async_reuse_block", s_async_reuse_block},
    {"async_wait_blocks", s_async_wait_blocks},
    {"async_completion_port_routing", s_async_completion_port_routing},
};

int main(int argc, char** argv)
{
    g_main_tid = GetCurrentThreadId();
    const char* only = argc > 1 ? argv[1] : nullptr;
    int n = 0;
    for (const Scn& s : kScenarios) {
        if (only && strcmp(only, s.name) != 0) continue;
        g_scn = s.name;
        EV("BEGIN");
        s.fn();
        Sleep(20);   // let stray pool callbacks land inside their scenario
        EV("END");
        ++n;
        std::lock_guard<std::mutex> lk(g_mu);
        for (auto& l : g_lines) printf("%s\n", l.c_str());
        g_lines.clear();
        fflush(stdout);
    }
    printf("# impl=%s scenarios=%d\n", SC_IMPL, n);
    return 0;
}
