/* xgameruntime_provider.c -- host implementation of the recovered runtime
 * provider protocol (QueryApiImpl + interface 073B7DCB-...).  See
 * gdkhost/xgameruntime_provider.h for the evidence and the slot map.
 */
#include "xtaskqueue_internal.h"
#include "gdkhost/xgameruntime_provider.h"

static const gdkhost_guid k_iid_xasync = GDKHOST_RT_XASYNC_TASKQUEUE_GUID_INIT;
static const gdkhost_guid k_iid_unknown =
    { 0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0, 0, 0, 0, 0, 0, 0x46 } };

/* Interfaces the title asks QueryApiImpl for (GUIDs recovered from the
 * authorized EXE image).  Each is served as a COM-shaped object whose slots
 * log their index so the next trace names the exact slot a title uses. */
static const gdkhost_guid k_iid_xpackage =
    { 0xAF406016u, 0xE850u, 0x4AA8u, { 0xA8, 0x8D, 0x2F, 0x3D, 0xCB, 0x9D, 0xAC, 0x7E } };
static const gdkhost_guid k_iid_xpls =
    { 0xF4FAF4D4u, 0x2D04u, 0x4FCEu, { 0xB3, 0xE0, 0x47, 0x4A, 0x71, 0x3A, 0x3E, 0x84 } };
static const gdkhost_guid k_iid_xsystem_analytics =
    { 0xB884675Du, 0xB738u, 0x4A9Cu, { 0x81, 0x5D, 0x9A, 0x9A, 0x1E, 0x0C, 0x6C, 0x9B } };
static const gdkhost_guid k_iid_xsystem =
    { 0xE349BD1Au, 0xFC20u, 0x4E40u, { 0xB9, 0x9C, 0x41, 0x78, 0xCC, 0x6B, 0x40, 0x9F } };

static volatile LONG64 g_served, g_refused, g_init, g_uninit, g_unknown_slot;
static volatile LONG64 g_v1, g_v2, g_flags;

static int guid_eq(const gdkhost_guid* a, const gdkhost_guid* b)
{
    return memcmp(a, b, sizeof *a) == 0;
}

/* ------------------------------------------------------------------ */
/* the interface object: a static COM-shaped singleton                */
/* ------------------------------------------------------------------ */
typedef struct rt_object { const void* const* vtbl; } rt_object;
static rt_object g_object;

static gdkhost_hresult GDKHOST_CALL v_query_interface(void* self, const gdkhost_guid* riid, void** out)
{
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!riid) return GDKHOST_E_POINTER;
    if (guid_eq(riid, &k_iid_xasync) || guid_eq(riid, &k_iid_unknown)) {
        *out = self;
        return GDKHOST_S_OK;
    }
    return GDKHOST_E_NOINTERFACE;
}
static uint32_t GDKHOST_CALL v_add_ref(void* self) { (void)self; return 2; }
static uint32_t GDKHOST_CALL v_release(void* self) { (void)self; return 1; }

static gdkhost_hresult GDKHOST_CALL v_unknown_hr2(void* self, void* a, void* b)
{
    (void)self; (void)a; (void)b;
    InterlockedIncrement64(&g_unknown_slot);
    return GDKHOST_E_NOTIMPL;
}
/* Slot 4: unknown in the target title scan (no call site; declaration order
 * suggests XAsyncGetResultSize).  The Psychonauts 2 testbed calls it 13x
 * as (XAsyncBlock*, &stack_size_t), which excludes XAsyncRun(block, work)
 * for that GDK.  Served as XAsyncGetResultSize, but never writes through a
 * pointer into executable memory, so a mis-identification cannot corrupt
 * code: it returns E_NOTIMPL instead. */
static gdkhost_hresult GDKHOST_CALL v_slot4_result_size(void* self, gdkhost_xasync_block* b, size_t* size)
{
    MEMORY_BASIC_INFORMATION mbi;
    (void)self;
    if (size && VirtualQuery(size, &mbi, sizeof mbi) == sizeof mbi &&
        (mbi.Protect & (PAGE_EXECUTE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE |
                        PAGE_EXECUTE_WRITECOPY))) {
        InterlockedIncrement64(&g_unknown_slot);
        return GDKHOST_E_NOTIMPL;
    }
    return gdkhost_xasync_get_result_size(b, size);
}

static gdkhost_hresult GDKHOST_CALL v_unknown_hr0(void* self)
{
    (void)self;
    InterlockedIncrement64(&g_unknown_slot);
    return GDKHOST_E_NOTIMPL;
}

#define SELF void* self
#define UNUSED_SELF (void)self

static gdkhost_hresult GDKHOST_CALL v_get_status(SELF, gdkhost_xasync_block* b, bool w)
{ UNUSED_SELF; return gdkhost_xasync_get_status(b, w); }
static void GDKHOST_CALL v_cancel(SELF, gdkhost_xasync_block* b)
{ UNUSED_SELF; gdkhost_xasync_cancel(b); }
static gdkhost_hresult GDKHOST_CALL v_begin(SELF, gdkhost_xasync_block* b, void* c, const void* i,
                                            const char* n, gdkhost_xasync_provider* p)
{ UNUSED_SELF; return gdkhost_xasync_begin(b, c, i, n, p); }
static gdkhost_hresult GDKHOST_CALL v_schedule(SELF, gdkhost_xasync_block* b, uint32_t d)
{ UNUSED_SELF; return gdkhost_xasync_schedule(b, d); }
static void GDKHOST_CALL v_complete(SELF, gdkhost_xasync_block* b, gdkhost_hresult r, size_t s)
{ UNUSED_SELF; gdkhost_xasync_complete(b, r, s); }
static gdkhost_hresult GDKHOST_CALL v_get_result(SELF, gdkhost_xasync_block* b, const void* i, size_t s,
                                                 void* buf, size_t* u)
{ UNUSED_SELF; return gdkhost_xasync_get_result(b, i, s, buf, u); }
static gdkhost_hresult GDKHOST_CALL v_create(SELF, uint32_t w, uint32_t c, gdkhost_xtaskqueue_handle* q)
{ UNUSED_SELF; return gdkhost_xtaskqueue_create(w, c, q); }
static gdkhost_hresult GDKHOST_CALL v_create_composite(SELF, gdkhost_xtaskqueue_port_handle w,
                                                       gdkhost_xtaskqueue_port_handle c,
                                                       gdkhost_xtaskqueue_handle* q)
{ UNUSED_SELF; return gdkhost_xtaskqueue_create_composite(w, c, q); }
static gdkhost_hresult GDKHOST_CALL v_get_port(SELF, gdkhost_xtaskqueue_handle q, uint32_t p,
                                               gdkhost_xtaskqueue_port_handle* ph)
{ UNUSED_SELF; return gdkhost_xtaskqueue_get_port(q, p, ph); }
static gdkhost_hresult GDKHOST_CALL v_duplicate(SELF, gdkhost_xtaskqueue_handle q, gdkhost_xtaskqueue_handle* d)
{ UNUSED_SELF; return gdkhost_xtaskqueue_duplicate_handle(q, d); }
static bool GDKHOST_CALL v_dispatch(SELF, gdkhost_xtaskqueue_handle q, uint32_t p, uint32_t t)
{ UNUSED_SELF; return gdkhost_xtaskqueue_dispatch(q, p, t); }
static void GDKHOST_CALL v_close(SELF, gdkhost_xtaskqueue_handle q)
{ UNUSED_SELF; gdkhost_xtaskqueue_close_handle(q); }
static gdkhost_hresult GDKHOST_CALL v_submit(SELF, gdkhost_xtaskqueue_handle q, uint32_t p, void* c,
                                             gdkhost_xtaskqueue_callback* cb)
{ UNUSED_SELF; return gdkhost_xtaskqueue_submit_callback(q, p, c, cb); }
static gdkhost_hresult GDKHOST_CALL v_submit_delayed(SELF, gdkhost_xtaskqueue_handle q, uint32_t p,
                                                     uint32_t d, void* c, gdkhost_xtaskqueue_callback* cb)
{ UNUSED_SELF; return gdkhost_xtaskqueue_submit_delayed_callback(q, p, d, c, cb); }
static gdkhost_hresult GDKHOST_CALL v_register_waiter(SELF, gdkhost_xtaskqueue_handle q, uint32_t p,
                                                      gdkhost_wait_handle h, void* c,
                                                      gdkhost_xtaskqueue_callback* cb,
                                                      gdkhost_xtaskqueue_registration_token* t)
{ UNUSED_SELF; return gdkhost_xtaskqueue_register_waiter(q, p, h, c, cb, t); }
static void GDKHOST_CALL v_unregister_any(SELF, gdkhost_xtaskqueue_handle q,
                                          gdkhost_xtaskqueue_registration_token t)
{ UNUSED_SELF; gdkhost_xtaskqueue_unregister_any(q, t); }
static gdkhost_hresult GDKHOST_CALL v_terminate(SELF, gdkhost_xtaskqueue_handle q, bool w, void* c,
                                                gdkhost_xtaskqueue_terminated_callback* cb)
{ UNUSED_SELF; return gdkhost_xtaskqueue_terminate(q, w, c, cb); }
static gdkhost_hresult GDKHOST_CALL v_register_monitor(SELF, gdkhost_xtaskqueue_handle q, void* c,
                                                       gdkhost_xtaskqueue_monitor_callback* cb,
                                                       gdkhost_xtaskqueue_registration_token* t)
{ UNUSED_SELF; return gdkhost_xtaskqueue_register_monitor(q, c, cb, t); }
static bool GDKHOST_CALL v_get_process_queue(SELF, gdkhost_xtaskqueue_handle* q)
{ UNUSED_SELF; return gdkhost_xtaskqueue_get_current_process_task_queue(q); }
static void GDKHOST_CALL v_set_process_queue(SELF, gdkhost_xtaskqueue_handle q)
{ UNUSED_SELF; gdkhost_xtaskqueue_set_current_process_task_queue(q); }
static gdkhost_hresult GDKHOST_CALL v_set_time_sensitive(SELF, bool t)
{ UNUSED_SELF; return gdkhost_xthread_set_time_sensitive(t); }
static void GDKHOST_CALL v_assert_not_time_sensitive(SELF)
{ UNUSED_SELF; gdkhost_xthread_assert_not_time_sensitive(); }
static bool GDKHOST_CALL v_is_time_sensitive(SELF)
{ UNUSED_SELF; return gdkhost_xthread_is_time_sensitive(); }

/* Function pointers are stored as const void* (object pointers) only for
 * table layout; each slot is called through its own correct type by the
 * guest.  A union avoids the ISO C object/function pointer cast warning. */
typedef union rt_slot { const void* p; void (*fn)(void); } rt_slot;
#define S(f) { .fn = (void (*)(void))(f) }
static const rt_slot g_vtbl[31] = {
    S(v_query_interface),          /*  0 */
    S(v_add_ref),                  /*  1 */
    S(v_release),                  /*  2 */
    S(v_get_status),               /*  3 XAsyncGetStatus */
    S(v_slot4_result_size),        /*  4 XAsyncGetResultSize (guarded, see above) */
    S(v_cancel),                   /*  5 XAsyncCancel */
    S(v_unknown_hr2),              /*  6 unknown (XAsyncRun?) */
    S(v_begin),                    /*  7 XAsyncBegin */
    S(v_unknown_hr0),              /*  8 no thunk observed */
    S(v_schedule),                 /*  9 XAsyncSchedule */
    S(v_complete),                 /* 10 XAsyncComplete */
    S(v_get_result),               /* 11 XAsyncGetResult */
    S(v_create),                   /* 12 XTaskQueueCreate */
    S(v_create_composite),         /* 13 XTaskQueueCreateComposite */
    S(v_get_port),                 /* 14 XTaskQueueGetPort */
    S(v_duplicate),                /* 15 XTaskQueueDuplicateHandle */
    S(v_dispatch),                 /* 16 XTaskQueueDispatch */
    S(v_close),                    /* 17 XTaskQueueCloseHandle */
    S(v_submit),                   /* 18 XTaskQueueSubmitCallback */
    S(v_submit_delayed),           /* 19 XTaskQueueSubmitDelayedCallback */
    S(v_register_waiter),          /* 20 XTaskQueueRegisterWaiter */
    S(v_unregister_any),           /* 21 Unregister{Waiter|Monitor} */
    S(v_terminate),                /* 22 XTaskQueueTerminate */
    S(v_register_monitor),         /* 23 XTaskQueueRegisterMonitor */
    S(v_unregister_any),           /* 24 Unregister{Waiter|Monitor} */
    S(v_get_process_queue),        /* 25 XTaskQueueGetCurrentProcessTaskQueue */
    S(v_set_process_queue),        /* 26 XTaskQueueSetCurrentProcessTaskQueue */
    S(v_set_time_sensitive),       /* 27 XThreadSetTimeSensitive */
    S(v_unknown_hr0),              /* 28 unknown */
    S(v_assert_not_time_sensitive),/* 29 XThreadAssertNotTimeSensitive */
    S(v_is_time_sensitive),        /* 30 XThreadIsTimeSensitive */
};
#undef S

typedef char rt_slot_is_pointer_sized[(sizeof(rt_slot) == sizeof(void*)) ? 1 : -1];

/* ------------------------------------------------------------------ */
/* generic served interfaces (XPackage / XPLS / XSystem)              */
/* ------------------------------------------------------------------ */
/* The exact slot maps of these interfaces are not recovered yet.  Each
 * object is a COM-shaped singleton with 64 slots; every slot logs its index
 * (so the trace names the slot a title actually calls) and returns S_OK.
 * QueryInterface answers any IID with the same object, AddRef/Release keep
 * the singleton alive. */
#define GDKHOST_GENERIC_SLOTS 64
typedef struct generic_object {
    const void* const* vtbl;
    uint32_t which; /* 0 XPackage, 1 XPLS, 2 XSystem, 3 XSystemAnalytics */
} generic_object;

static generic_object g_generic[4];
static const char* const k_generic_names[4] = {
    "XPackage", "XPersistentLocalStorage", "XSystem", "XSystemGetAnalyticsInfo"
};

static gdkhost_hresult GDKHOST_CALL g_query_interface(void* self, const gdkhost_guid* riid, void** out)
{
    (void)riid;
    if (!out) return GDKHOST_E_POINTER;
    *out = self;
    return GDKHOST_S_OK;
}
static uint32_t GDKHOST_CALL g_add_ref(void* self) { (void)self; return 2; }
static uint32_t GDKHOST_CALL g_release(void* self) { (void)self; return 1; }

/* Every unknown slot: log which one, succeed without touching arguments.
 * One trampoline per slot so a crash or a trace line names the exact slot. */
#define GDKHOST_SLOT_FN(n)                                                     \
    static gdkhost_hresult GDKHOST_CALL g_slot_##n(void* self)                 \
    {                                                                          \
        generic_object* o = (generic_object*)self;                             \
        char line[96];                                                         \
        snprintf(line, sizeof line, "%s slot %u",                              \
                 o && o->which < 4 ? k_generic_names[o->which] : "generic",    \
                 (unsigned)(n));                                               \
        gdkhost_log(3, line);                                                  \
        return GDKHOST_S_OK;                                                   \
    }
GDKHOST_SLOT_FN(3)  GDKHOST_SLOT_FN(4)  GDKHOST_SLOT_FN(5)  GDKHOST_SLOT_FN(6)
GDKHOST_SLOT_FN(7)  GDKHOST_SLOT_FN(8)  GDKHOST_SLOT_FN(9)  GDKHOST_SLOT_FN(10)
GDKHOST_SLOT_FN(11) GDKHOST_SLOT_FN(12) GDKHOST_SLOT_FN(13) GDKHOST_SLOT_FN(14)
GDKHOST_SLOT_FN(15) GDKHOST_SLOT_FN(16) GDKHOST_SLOT_FN(17) GDKHOST_SLOT_FN(18)
GDKHOST_SLOT_FN(19) GDKHOST_SLOT_FN(20) GDKHOST_SLOT_FN(21) GDKHOST_SLOT_FN(22)
GDKHOST_SLOT_FN(23) GDKHOST_SLOT_FN(24) GDKHOST_SLOT_FN(25) GDKHOST_SLOT_FN(26)
GDKHOST_SLOT_FN(27) GDKHOST_SLOT_FN(28) GDKHOST_SLOT_FN(29) GDKHOST_SLOT_FN(30)
GDKHOST_SLOT_FN(31) GDKHOST_SLOT_FN(32) GDKHOST_SLOT_FN(33) GDKHOST_SLOT_FN(34)
GDKHOST_SLOT_FN(35) GDKHOST_SLOT_FN(36) GDKHOST_SLOT_FN(37) GDKHOST_SLOT_FN(38)
GDKHOST_SLOT_FN(39) GDKHOST_SLOT_FN(40) GDKHOST_SLOT_FN(41) GDKHOST_SLOT_FN(42)
GDKHOST_SLOT_FN(43) GDKHOST_SLOT_FN(44) GDKHOST_SLOT_FN(45) GDKHOST_SLOT_FN(46)
GDKHOST_SLOT_FN(47) GDKHOST_SLOT_FN(48) GDKHOST_SLOT_FN(49) GDKHOST_SLOT_FN(50)
GDKHOST_SLOT_FN(51) GDKHOST_SLOT_FN(52) GDKHOST_SLOT_FN(53) GDKHOST_SLOT_FN(54)
GDKHOST_SLOT_FN(55) GDKHOST_SLOT_FN(56) GDKHOST_SLOT_FN(57) GDKHOST_SLOT_FN(58)
GDKHOST_SLOT_FN(59) GDKHOST_SLOT_FN(60) GDKHOST_SLOT_FN(61) GDKHOST_SLOT_FN(62)
GDKHOST_SLOT_FN(63)

static void* const g_slot_noop_by_index[GDKHOST_GENERIC_SLOTS] = {
    NULL, NULL, NULL,
    (void*)g_slot_3,  (void*)g_slot_4,  (void*)g_slot_5,  (void*)g_slot_6,
    (void*)g_slot_7,  (void*)g_slot_8,  (void*)g_slot_9,  (void*)g_slot_10,
    (void*)g_slot_11, (void*)g_slot_12, (void*)g_slot_13, (void*)g_slot_14,
    (void*)g_slot_15, (void*)g_slot_16, (void*)g_slot_17, (void*)g_slot_18,
    (void*)g_slot_19, (void*)g_slot_20, (void*)g_slot_21, (void*)g_slot_22,
    (void*)g_slot_23, (void*)g_slot_24, (void*)g_slot_25, (void*)g_slot_26,
    (void*)g_slot_27, (void*)g_slot_28, (void*)g_slot_29, (void*)g_slot_30,
    (void*)g_slot_31, (void*)g_slot_32, (void*)g_slot_33, (void*)g_slot_34,
    (void*)g_slot_35, (void*)g_slot_36, (void*)g_slot_37, (void*)g_slot_38,
    (void*)g_slot_39, (void*)g_slot_40, (void*)g_slot_41, (void*)g_slot_42,
    (void*)g_slot_43, (void*)g_slot_44, (void*)g_slot_45, (void*)g_slot_46,
    (void*)g_slot_47, (void*)g_slot_48, (void*)g_slot_49, (void*)g_slot_50,
    (void*)g_slot_51, (void*)g_slot_52, (void*)g_slot_53, (void*)g_slot_54,
    (void*)g_slot_55, (void*)g_slot_56, (void*)g_slot_57, (void*)g_slot_58,
    (void*)g_slot_59, (void*)g_slot_60, (void*)g_slot_61, (void*)g_slot_62,
    (void*)g_slot_63,
};

/* XSystemGetAnalyticsInfo: 16-byte struct returned by value (sret in RCX,
 * this in RDX).  The host reports Windows/PC and never claims a console. */
static void* GDKHOST_CALL g_slot_analytics_sret(void* sret, void* self)
{
    uint8_t info[16];
    (void)self;
    memset(info, 0, sizeof info);
    /* 16 bytes: two 8-byte version words (major, minor, build, revision)
     * plus family/form strings live beyond; zeroed is a truthful "unknown". */
    if (sret && gdkhost__writable_range(sret, sizeof info)) {
        memcpy(sret, info, sizeof info);
    }
    gdkhost_log(3, "XSystemGetAnalyticsInfo");
    return sret;
}

/* XSystem vtable slot 4 (+0x20): offline sandbox label query
 * (self, size_t cap, char* out, size_t* used).  VIctory's xsystem.rs serves
 * the same slot with the offline label "RETAIL"; returning it is an
 * offline classification only. */
static gdkhost_hresult GDKHOST_CALL g_xsystem_sandbox(void* self, size_t cap, char* out,
                                                    size_t* used)
{
    static const char sandbox[] = "RETAIL";
    (void)self;
    if (used && !gdkhost__writable_range(used, sizeof *used))
        return GDKHOST_E_POINTER;
    if (used) *used = sizeof sandbox;
    if (cap < sizeof sandbox) return (gdkhost_hresult)0x8007007Au; /* ERROR_INSUFFICIENT_BUFFER */
    if (!out || !gdkhost__writable_range(out, sizeof sandbox))
        return GDKHOST_E_POINTER;
    memcpy(out, sandbox, sizeof sandbox);
    gdkhost_log(2, "XSystem sandbox: returned offline RETAIL label");
    return GDKHOST_S_OK;
}

static void* g_generic_vtbl[GDKHOST_GENERIC_SLOTS];
static void* g_analytics_vtbl[GDKHOST_GENERIC_SLOTS];
static void* g_xsystem_vtbl[GDKHOST_GENERIC_SLOTS];

static void init_generic_vtbl(void)
{
    uint32_t i;
    if (g_generic_vtbl[0]) return;
    for (i = 0; i < GDKHOST_GENERIC_SLOTS; i++) {
        g_generic_vtbl[i] = (void*)g_slot_noop_by_index[i];
        g_analytics_vtbl[i] = (void*)g_slot_noop_by_index[i];
    }
    g_generic_vtbl[0] = g_analytics_vtbl[0] = (void*)g_query_interface;
    g_generic_vtbl[1] = g_analytics_vtbl[1] = (void*)g_add_ref;
    g_generic_vtbl[2] = g_analytics_vtbl[2] = (void*)g_release;
    /* slot 3 of the analytics object is the 16-byte sret method */
    g_analytics_vtbl[3] = (void*)g_slot_analytics_sret;
    /* XSystem gets a dedicated copy of the generic table so slot 4 can be
     * the offline sandbox query without disturbing the shared slots. */
    memcpy(g_xsystem_vtbl, g_generic_vtbl, sizeof g_xsystem_vtbl);
    g_xsystem_vtbl[4] = (void*)g_xsystem_sandbox;
    for (i = 0; i < 4; i++) g_generic[i].which = i;
    g_generic[0].vtbl = (const void* const*)g_generic_vtbl;
    g_generic[1].vtbl = (const void* const*)g_generic_vtbl;
    g_generic[2].vtbl = (const void* const*)g_xsystem_vtbl;
    g_generic[3].vtbl = (const void* const*)g_analytics_vtbl;
}

/* ------------------------------------------------------------------ */
/* offline XUser + XNetworking                                        */
/* ------------------------------------------------------------------ */
/* Slot maps follow VIctory (GPL-3.0-or-later) xuser.rs / xnetworking.rs:
 * one offline local user, signed in, never a guest, every privilege; the
 * network stack is initialized but reaches nothing. */
static const gdkhost_guid k_xuser_provider =
    { 0x01ACD177u, 0x91F9u, 0x4763u, { 0xA3, 0x8E, 0xCC, 0xBB, 0x55, 0xCE, 0x32, 0xE0 } };
static const gdkhost_guid k_xuser_iid =
    { 0xEB9BF948u, 0x18DCu, 0x4D82u, { 0xBB, 0xCC, 0x40, 0xE0, 0xA8, 0x09, 0xC4, 0xC0 } };
static const gdkhost_guid k_xuser_gamertag_iid =
    { 0xCEF4FAC0u, 0x7676u, 0x4A94u, { 0xA1, 0x19, 0x4C, 0x43, 0xF9, 0xEB, 0x5B, 0x74 } };
static const gdkhost_guid k_xuser_device_provider =
    { 0x7D824997u, 0x10DCu, 0x45ABu, { 0x86, 0xB7, 0x27, 0x37, 0x76, 0x7C, 0x0B, 0xF1 } };
static const gdkhost_guid k_xuser_device_iid =
    { 0x0CC6A956u, 0xE7E1u, 0x4FDFu, { 0x93, 0x41, 0x9D, 0x5D, 0xA6, 0x49, 0xEB, 0xC8 } };
static const gdkhost_guid k_xnet_provider =
    { 0x37E56907u, 0x2F10u, 0x41E8u, { 0xB7, 0x2F, 0x36, 0xED, 0xB1, 0x85, 0x33, 0x1A } };
static const gdkhost_guid k_xnet_iid =
    { 0xBF2346B2u, 0x39AFu, 0x4658u, { 0xB5, 0xEA, 0x44, 0x71, 0x3C, 0x7E, 0x83, 0xB3 } };

#define XU_XUID      UINT64_C(0x0009000000000001)
#define XU_LOCAL_ID  UINT64_C(1)
#define XU_NOT_FOUND ((gdkhost_hresult)0x89245104u)
#define XU_NO_TOKEN  ((gdkhost_hresult)0x89245111u)
#define XN_UNREACH   ((gdkhost_hresult)0x800704CFu)

static uint64_t g_xuser_obj[8];          /* the user handle target (opaque) */
static const void* const g_xuser_handle = g_xuser_obj;
static volatile LONG64 g_xu_token;

static int xu_w(void* p, size_t n) { return p && gdkhost__writable_range(p, n); }

/* async: identity tags + one provider; context carries the result kind */
static const char k_id_add = 'A', k_id_resolve = 'R', k_id_token = 'T',
                  k_id_port = 'P', k_id_sec = 'S';
static gdkhost_hresult GDKHOST_CALL xu_provider(gdkhost_xasync_op op,
                                                const gdkhost_xasync_provider_data* d)
{
    uintptr_t kind = (uintptr_t)d->context;
    if (op == GDKHOST_XASYNC_OP_BEGIN) {
        switch (kind) {
        case 'A': gdkhost_xasync_complete(d->async, GDKHOST_S_OK, sizeof(void*)); break;
        case 'P': gdkhost_xasync_complete(d->async, GDKHOST_S_OK, sizeof(uint16_t)); break;
        case 'R': gdkhost_xasync_complete(d->async, GDKHOST_S_OK, 0); break;
        case 'T': gdkhost_xasync_complete(d->async, XU_NO_TOKEN, 0); break;
        default:  gdkhost_xasync_complete(d->async, XN_UNREACH, 0); break;
        }
    } else if (op == GDKHOST_XASYNC_OP_GET_RESULT && d->buffer) {
        if (kind == 'A' && d->bufferSize >= sizeof(void*))
            memcpy(d->buffer, &g_xuser_handle, sizeof(void*));
        else if (kind == 'P' && d->bufferSize >= 2) {
            uint16_t port = 3074; memcpy(d->buffer, &port, 2);
        }
    }
    return GDKHOST_S_OK;
}
static gdkhost_hresult xu_begin(gdkhost_xasync_block* b, char kind, const void* id, const char* nm)
{
    return gdkhost_xasync_begin(b, (void*)(uintptr_t)kind, id, nm, xu_provider);
}

static gdkhost_hresult GDKHOST_CALL xu_qi(void* self, const gdkhost_guid* riid, void** out)
{ (void)riid; if (!out) return GDKHOST_E_POINTER; *out = self; return GDKHOST_S_OK; }
static uint32_t GDKHOST_CALL xu_addref(void* self) { (void)self; return 1; }

#define XU_MISSING_FN(n)                                                        \
    static gdkhost_hresult GDKHOST_CALL xu_missing_##n(void* self)              \
    { char l[64]; (void)self; snprintf(l, sizeof l, "XUser/XNet slot 0x%x E_NOTIMPL", (n) * 8); \
      gdkhost_log(2, l); return GDKHOST_E_NOTIMPL; }
XU_MISSING_FN(6)  XU_MISSING_FN(16) XU_MISSING_FN(17) XU_MISSING_FN(18)
XU_MISSING_FN(26) XU_MISSING_FN(27) XU_MISSING_FN(28) XU_MISSING_FN(29)
XU_MISSING_FN(30) XU_MISSING_FN(31) XU_MISSING_FN(32) XU_MISSING_FN(7)
XU_MISSING_FN(11) XU_MISSING_FN(12) XU_MISSING_FN(13)

static gdkhost_hresult GDKHOST_CALL xu_duplicate(void* s, const void* h, const void** out)
{ (void)s; (void)h; if (!xu_w(out, sizeof *out)) return GDKHOST_E_INVALIDARG; *out = g_xuser_handle; return GDKHOST_S_OK; }
static void GDKHOST_CALL xu_close(void* s, const void* h) { (void)s; (void)h; }
static int32_t GDKHOST_CALL xu_compare(void* s, const void* a, const void* b) { (void)s; return a == b ? 0 : 1; }
static gdkhost_hresult GDKHOST_CALL xu_add_async(void* s, uint32_t options, gdkhost_xasync_block* b)
{
    char l[80]; (void)s;
    snprintf(l, sizeof l, "XUserAddAsync(options=0x%x): offline local user", options);
    gdkhost_log(2, l);
    return xu_begin(b, 'A', &k_id_add, "XUserAddAsync");
}
static gdkhost_hresult GDKHOST_CALL xu_add_result(void* s, gdkhost_xasync_block* b, const void** out)
{ (void)s; return gdkhost_xasync_get_result(b, &k_id_add, sizeof(void*), (void*)out, NULL); }
static gdkhost_hresult GDKHOST_CALL xu_get_local_id(void* s, const void* h, uint64_t* out)
{ (void)s; (void)h; if (!xu_w(out, 8)) return GDKHOST_E_INVALIDARG; *out = XU_LOCAL_ID; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xu_find_local(void* s, uint64_t id, const void** out)
{ (void)s; if (!xu_w(out, sizeof *out)) return GDKHOST_E_INVALIDARG; if (id != XU_LOCAL_ID) return XU_NOT_FOUND; *out = g_xuser_handle; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xu_get_id(void* s, const void* h, uint64_t* out)
{ (void)s; (void)h; if (!xu_w(out, 8)) return GDKHOST_E_INVALIDARG; *out = XU_XUID; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xu_find_id(void* s, uint64_t id, const void** out)
{ (void)s; if (!xu_w(out, sizeof *out)) return GDKHOST_E_INVALIDARG; if (id != XU_XUID) return XU_NOT_FOUND; *out = g_xuser_handle; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xu_is_guest(void* s, const void* h, bool* out)
{ (void)s; (void)h; if (!xu_w(out, 1)) return GDKHOST_E_INVALIDARG; *out = false; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xu_state(void* s, const void* h, uint32_t* out)
{ (void)s; (void)h; if (!xu_w(out, 4)) return GDKHOST_E_INVALIDARG; *out = 0u; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xu_gamertag(void* s, const void* h, uint32_t comp, size_t size,
                                                char* buf, size_t* used)
{
    const char* name = comp == 2u ? "" : "Player";
    size_t n = strlen(name) + 1u;
    (void)s; (void)h;
    if (used && xu_w(used, sizeof *used)) *used = n;
    if (size < n || !xu_w(buf, n)) return (gdkhost_hresult)0x8007007Au;
    memcpy(buf, name, n);
    return GDKHOST_S_OK;
}
static gdkhost_hresult GDKHOST_CALL xu_gamertag_obj(void* s, const void* h, uint32_t comp, size_t size,
                                                    char* buf, size_t* used)
{ return xu_gamertag(s, h, comp, size, buf, used); }
static gdkhost_hresult GDKHOST_CALL xu_age(void* s, const void* h, uint32_t* out)
{ (void)s; (void)h; if (!xu_w(out, 4)) return GDKHOST_E_INVALIDARG; *out = 3u; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xu_check_priv(void* s, const void* h, uint32_t opt, uint32_t priv,
                                                  bool* has, uint32_t* reason)
{
    (void)s; (void)h; (void)opt; (void)priv;
    if (reason && xu_w(reason, 4)) *reason = 0u;
    if (!xu_w(has, 1)) return GDKHOST_E_INVALIDARG;
    *has = true;
    return GDKHOST_S_OK;
}
static gdkhost_hresult GDKHOST_CALL xu_resolve_async(void* s, const void* h, uint32_t o, uint32_t p,
                                                     gdkhost_xasync_block* b)
{ (void)s; (void)h; (void)o; (void)p; return xu_begin(b, 'R', &k_id_resolve, "XUserResolvePrivilege"); }
static gdkhost_hresult GDKHOST_CALL xu_resolve_result(void* s, gdkhost_xasync_block* b)
{ (void)s; return gdkhost_xasync_get_result(b, &k_id_resolve, 0, NULL, NULL); }
static gdkhost_hresult GDKHOST_CALL xu_token_async(void* s, const void* h, uint32_t o, const char* m,
                                                   const char* url, size_t hc, const void* hd,
                                                   size_t bs, const void* bd, gdkhost_xasync_block* b)
{ (void)s; (void)h; (void)o; (void)m; (void)url; (void)hc; (void)hd; (void)bs; (void)bd;
  return xu_begin(b, 'T', &k_id_token, "XUserGetTokenAndSignature"); }
static gdkhost_hresult GDKHOST_CALL xu_token_size(void* s, gdkhost_xasync_block* b, size_t* out)
{ (void)s; return gdkhost_xasync_get_result_size(b, out); }
static gdkhost_hresult GDKHOST_CALL xu_token_result(void* s, gdkhost_xasync_block* b, size_t size,
                                                    void* buf, void** data, size_t* used)
{ (void)s; (void)data; return gdkhost_xasync_get_result(b, &k_id_token, size, buf, used); }
static gdkhost_hresult GDKHOST_CALL xu_register(void* s, const void* q, void* c, const void* cb, uint64_t* out)
{ (void)s; (void)q; (void)c; (void)cb; if (!xu_w(out, 8)) return GDKHOST_E_INVALIDARG;
  *out = (uint64_t)InterlockedIncrement64(&g_xu_token); return GDKHOST_S_OK; }
static bool GDKHOST_CALL xu_unregister(void* s, uint64_t t, bool w) { (void)s; (void)t; (void)w; return true; }
static gdkhost_hresult GDKHOST_CALL xu_find_device(void* s, const void* dev, const void** out)
{ (void)s; (void)dev; (void)out; return XU_NOT_FOUND; }

/* networking */
static gdkhost_hresult GDKHOST_CALL xn_port(void* s, uint16_t* out)
{ (void)s; if (!xu_w(out, 2)) return GDKHOST_E_INVALIDARG; *out = 3074; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xn_port_async(void* s, gdkhost_xasync_block* b)
{ (void)s; return xu_begin(b, 'P', &k_id_port, "XNetworkingQueryPreferredLocalUdpMultiplayerPort"); }
static gdkhost_hresult GDKHOST_CALL xn_port_result(void* s, gdkhost_xasync_block* b, uint16_t* out)
{ (void)s; return gdkhost_xasync_get_result(b, &k_id_port, 2, out, NULL); }
static gdkhost_hresult GDKHOST_CALL xn_sec_async(void* s, const char* url, gdkhost_xasync_block* b)
{ (void)s; (void)url; return xu_begin(b, 'S', &k_id_sec, "XNetworkingQuerySecurityInformation"); }
static gdkhost_hresult GDKHOST_CALL xn_sec_size(void* s, gdkhost_xasync_block* b, size_t* out)
{ (void)s; return gdkhost_xasync_get_result_size(b, out); }
static gdkhost_hresult GDKHOST_CALL xn_sec_result(void* s, gdkhost_xasync_block* b, size_t size,
                                                  size_t* used, void* buf, void** info)
{ (void)s; (void)info; return gdkhost_xasync_get_result(b, &k_id_sec, size, buf, used); }
static gdkhost_hresult GDKHOST_CALL xn_verify(void* s, void* req, const void* info)
{ (void)s; (void)req; (void)info; return XN_UNREACH; }
static gdkhost_hresult GDKHOST_CALL xn_hint(void* s, uint8_t* out)
{
    uint32_t level = 1u; /* initialized, no connectivity */
    (void)s;
    if (!xu_w(out, 16)) return GDKHOST_E_INVALIDARG;
    memset(out, 0, 16);
    memcpy(out, &level, 4);
    out[12] = 1u;        /* initialized */
    gdkhost_log(2, "XNetworkingGetConnectivityHint: offline (level 1, initialized)");
    return GDKHOST_S_OK;
}

#define F(f) (void*)(f)
static void* const g_xuser_vtbl[35] = {
    F(xu_qi), F(xu_addref), F(xu_addref), F(xu_duplicate), F(xu_close), F(xu_compare),
    F(xu_missing_6), F(xu_add_async), F(xu_add_result), F(xu_get_local_id), F(xu_find_local),
    F(xu_get_id), F(xu_find_id), F(xu_is_guest), F(xu_state), F(xu_gamertag),
    F(xu_missing_16), F(xu_missing_17), F(xu_missing_18), F(xu_age), F(xu_check_priv),
    F(xu_resolve_async), F(xu_resolve_result), F(xu_token_async), F(xu_token_size),
    F(xu_token_result), F(xu_missing_26), F(xu_missing_27), F(xu_missing_28),
    F(xu_missing_29), F(xu_missing_30), F(xu_missing_31), F(xu_missing_32),
    F(xu_register), F(xu_unregister),
};
static void* const g_xuser_gamertag_vtbl[4] = { F(xu_qi), F(xu_addref), F(xu_addref), F(xu_gamertag_obj) };
static void* const g_xuser_device_vtbl[6] = {
    F(xu_qi), F(xu_addref), F(xu_addref), F(xu_find_device), F(xu_register), F(xu_unregister) };
static void* const g_xnet_vtbl[18] = {
    F(xu_qi), F(xu_addref), F(xu_addref), F(xn_port), F(xn_port_async), F(xn_port_result),
    F(xu_missing_6), F(xu_missing_7), F(xn_sec_async), F(xn_sec_size), F(xn_sec_result),
    F(xu_missing_11), F(xu_missing_12), F(xu_missing_13), F(xn_verify), F(xn_hint),
    F(xu_register), F(xu_unregister),
};
#undef F
static rt_object g_xuser_object = { (const void* const*)g_xuser_vtbl };
static rt_object g_xuser_gamertag_object = { (const void* const*)g_xuser_gamertag_vtbl };
static rt_object g_xuser_device_object = { (const void* const*)g_xuser_device_vtbl };
static rt_object g_xnet_object = { (const void* const*)g_xnet_vtbl };

/* Accessibility / speech synthesis (VIctory speech.rs): synthesis returns a
 * silent 44-byte WAV so a narration worker gets valid handles and plays
 * nothing; captions/high-contrast/speech-to-text stay E_NOTIMPL. */
static const gdkhost_guid k_speech_provider =
    { 0x3E241977u, 0x6237u, 0x41E9u, { 0x85, 0x59, 0x10, 0x2C, 0x2D, 0x99, 0x83, 0xF1 } };
static const gdkhost_guid k_speech_iid =
    { 0xD722B373u, 0x8C4Du, 0x4692u, { 0x9E, 0x51, 0xD6, 0xAD, 0x9B, 0x37, 0xAA, 0x7D } };
static const unsigned char k_silence_wav[44] = {
    'R','I','F','F', 0x24,0,0,0, 'W','A','V','E', 'f','m','t',' ', 0x10,0,0,0,
    0x01,0, 0x01,0, 0x80,0x3E,0,0, 0x00,0x7D,0,0, 0x02,0, 0x10,0,
    'd','a','t','a', 0,0,0,0 };
static const uint8_t g_speech_synth = 0, g_speech_stream = 0;
XU_MISSING_FN(3) XU_MISSING_FN(4) XU_MISSING_FN(5) XU_MISSING_FN(19) XU_MISSING_FN(20)
static gdkhost_hresult GDKHOST_CALL sp_enum(void* s, void* c, const void* cb) { (void)s; (void)c; (void)cb; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL sp_create(void* s, const void** out)
{ (void)s; if (!xu_w(out, sizeof *out)) return GDKHOST_E_INVALIDARG; *out = &g_speech_synth;
  gdkhost_log(2, "Speech: synthesizer created (silent)"); return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL sp_close(void* s, const void* h) { (void)s; (void)h; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL sp_set_voice(void* s, const void* h) { (void)s; (void)h; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL sp_set_custom(void* s, const void* h, const char* v) { (void)s; (void)h; (void)v; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL sp_stream(void* s, const void* h, const char* words, const void** out)
{ (void)s; (void)h; (void)words; if (!xu_w(out, sizeof *out)) return GDKHOST_E_INVALIDARG; *out = &g_speech_stream; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL sp_size(void* s, const void* h, size_t* out)
{ (void)s; (void)h; if (!xu_w(out, sizeof *out)) return GDKHOST_E_INVALIDARG; *out = sizeof k_silence_wav; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL sp_data(void* s, const void* h, size_t size, uint8_t* buf, size_t* used)
{
    (void)s; (void)h;
    if (size < sizeof k_silence_wav || !xu_w(buf, sizeof k_silence_wav))
        return (gdkhost_hresult)0x8007007Au;
    memcpy(buf, k_silence_wav, sizeof k_silence_wav);
    if (used && xu_w(used, sizeof *used)) *used = sizeof k_silence_wav;
    return GDKHOST_S_OK;
}
#define F(f) (void*)(f)
static void* const g_speech_vtbl[22] = {
    F(xu_qi), F(xu_addref), F(xu_addref), F(xu_missing_3), F(xu_missing_4), F(xu_missing_5),
    F(xu_missing_6), F(xu_missing_7), F(sp_enum), F(sp_create), F(sp_close), F(sp_set_voice),
    F(sp_set_custom), F(sp_stream), F(sp_close), F(sp_size), F(sp_data), F(xu_missing_17),
    F(xu_missing_18), F(xu_missing_19), F(xu_missing_20), F(sp_stream),
};

/* HDR mode (VIctory display.rs): presentation is SDR, so TryEnableHdrMode
 * (slot 0x20) returns the plain value 2 (disabled). */
static const gdkhost_guid k_hdr_provider =
    { 0x03F0FE74u, 0xFDD9u, 0x4E5Cu, { 0xB6, 0x30, 0xF9, 0x33, 0x9C, 0x47, 0xAC, 0xC5 } };
static const gdkhost_guid k_hdr_iid =
    { 0x35F07670u, 0x706Eu, 0x4BFBu, { 0x94, 0x76, 0x09, 0x07, 0x98, 0xC5, 0xEB, 0xF3 } };
static uint32_t GDKHOST_CALL hdr_try_enable(void* s, uint32_t pref, void* info)
{ (void)s; (void)pref; (void)info; gdkhost_log(2, "HDR mode: disabled (SDR presentation)"); return 2u; }
static void* const g_hdr_vtbl[5] = {
    F(xu_qi), F(xu_addref), F(xu_addref), F(xu_missing_3), F(hdr_try_enable),
};
#undef F
static rt_object g_speech_object = { (const void* const*)g_speech_vtbl };
static rt_object g_hdr_object = { (const void* const*)g_hdr_vtbl };

/* ------------------------------------------------------------------ */
/* offline XStore + XGameSave (VIctory GPL-3.0-or-later ABI)          */
/* ------------------------------------------------------------------ */
static const gdkhost_guid k_xstore_provider =
    { 0x0DD112ACu, 0x7C24u, 0x448Cu, { 0xB9, 0x2B, 0x39, 0x60, 0xFB, 0x5B, 0xD3, 0x0C } };
static const gdkhost_guid k_xstore_iid =
    { 0xB09D803Cu, 0x2414u, 0x4A05u, { 0x82, 0xC6, 0x66, 0xDF, 0xDC, 0x9E, 0x9A, 0x44 } };
static const gdkhost_guid k_xstore_durables_iid =
    { 0x2D42FEA5u, 0xE71Du, 0x4B76u, { 0x97, 0xCD, 0xC5, 0x0A, 0xFB, 0xB3, 0xAE, 0x5D } };
static const gdkhost_guid k_xgamesave_provider =
    { 0x704C3F58u, 0xE629u, 0x4CC2u, { 0xB1, 0x97, 0x30, 0x51, 0x1B, 0x99, 0x6F, 0xE2 } };
static const gdkhost_guid k_xgamesave_iid =
    { 0x1BFFF3AFu, 0xF14Au, 0x40A3u, { 0x8E, 0x35, 0x9A, 0xDA, 0x90, 0x65, 0x93, 0xF9 } };

#define XSTORE_NETWORK_ERR ((gdkhost_hresult)0x89245301u)
#define XGS_BLOB_NOT_FOUND ((gdkhost_hresult)0x80830008u)

static uint64_t g_xstore_ctx_obj, g_xstore_qry_obj, g_xstore_lic_valid, g_xstore_lic_invalid;
static uint64_t g_xgs_prov_obj, g_xgs_cont_obj, g_xgs_upd_obj;
static const char k_id_xs_lic = 'L', k_id_xs_qry = 'Q', k_id_xs_glic = 'G', k_id_xs_fail = 'F';
static const char k_id_xgs_init = 'I', k_id_xgs_quota = 'q', k_id_xgs_ok = 'O', k_id_xgs_bnf = 'B';

typedef struct xstore_game_license {
    char sku_store_id[18];
    uint8_t is_active;
    uint8_t is_trial_owned_by_this_user;
    uint8_t is_disc_license;
    uint8_t is_trial;
    uint8_t pad0[2];
    uint32_t trial_seconds_remaining;
    char trial_unique_id[64];
    uint8_t pad1[4];
    int64_t expiration;
} xstore_game_license;

static gdkhost_hresult GDKHOST_CALL xs_xgs_provider(gdkhost_xasync_op op,
                                                    const gdkhost_xasync_provider_data* d)
{
    uintptr_t kind = (uintptr_t)d->context;
    if (op == GDKHOST_XASYNC_OP_BEGIN) {
        switch (kind) {
        case 'G': gdkhost_xasync_complete(d->async, GDKHOST_S_OK, sizeof(xstore_game_license)); break;
        case 'Q': case 'L': case 'l': case 'I':
            gdkhost_xasync_complete(d->async, GDKHOST_S_OK, sizeof(void*)); break;
        case 'q': gdkhost_xasync_complete(d->async, GDKHOST_S_OK, sizeof(int64_t)); break;
        case 'O': gdkhost_xasync_complete(d->async, GDKHOST_S_OK, 0); break;
        case 'B': gdkhost_xasync_complete(d->async, XGS_BLOB_NOT_FOUND, 0); break;
        default:  gdkhost_xasync_complete(d->async, XSTORE_NETWORK_ERR, 0); break;
        }
    } else if (op == GDKHOST_XASYNC_OP_GET_RESULT && d->buffer) {
        if (kind == 'G' && d->bufferSize >= sizeof(xstore_game_license)) {
            xstore_game_license gl;
            memset(&gl, 0, sizeof gl);
            memcpy(gl.sku_store_id, "000000000000/0010", 17);
            gl.is_active = 1;
            memcpy(d->buffer, &gl, sizeof gl);
        } else if (kind == 'Q' && d->bufferSize >= sizeof(void*)) {
            void* p = &g_xstore_qry_obj; memcpy(d->buffer, &p, sizeof p);
        } else if (kind == 'L' && d->bufferSize >= sizeof(void*)) {
            void* p = &g_xstore_lic_valid; memcpy(d->buffer, &p, sizeof p);
        } else if (kind == 'l' && d->bufferSize >= sizeof(void*)) {
            void* p = &g_xstore_lic_invalid; memcpy(d->buffer, &p, sizeof p);
        } else if (kind == 'I' && d->bufferSize >= sizeof(void*)) {
            void* p = &g_xgs_prov_obj; memcpy(d->buffer, &p, sizeof p);
        } else if (kind == 'q' && d->bufferSize >= sizeof(int64_t)) {
            int64_t q = 256LL << 20; memcpy(d->buffer, &q, sizeof q);
        }
    }
    return GDKHOST_S_OK;
}
static gdkhost_hresult xs_begin(gdkhost_xasync_block* b, char k, const void* id, const char* nm)
{ return gdkhost_xasync_begin(b, (void*)(uintptr_t)k, id, nm, xs_xgs_provider); }

/* XStore methods */
static gdkhost_hresult GDKHOST_CALL xs_create_ctx(void* s, void* u, void** out)
{ (void)s; (void)u; if (!xu_w(out, sizeof *out)) return GDKHOST_E_POINTER; *out = &g_xstore_ctx_obj; return GDKHOST_S_OK; }
static void GDKHOST_CALL xs_close(void* s, void* h) { (void)s; (void)h; }
static gdkhost_hresult GDKHOST_CALL xs_offline5(void* s, void* h, uint32_t a, uint32_t b, gdkhost_xasync_block* blk)
{ (void)s; (void)h; (void)a; (void)b; return xs_begin(blk, 'F', &k_id_xs_fail, "XStoreOffline"); }
static gdkhost_hresult GDKHOST_CALL xs_offline4(void* s, void* h, const char* a, gdkhost_xasync_block* blk)
{ (void)s; (void)h; (void)a; return xs_begin(blk, 'F', &k_id_xs_fail, "XStoreOffline"); }
static gdkhost_hresult GDKHOST_CALL xs_offline3(void* s, void* h, gdkhost_xasync_block* blk)
{ (void)s; (void)h; return xs_begin(blk, 'F', &k_id_xs_fail, "XStoreOffline"); }
static gdkhost_hresult GDKHOST_CALL xs_entitled_async(void* s, void* h, uint32_t k, uint32_t pp, gdkhost_xasync_block* blk)
{ (void)s; (void)h; (void)k; (void)pp; return xs_begin(blk, 'Q', &k_id_xs_qry, "XStoreEntitled"); }
static gdkhost_hresult GDKHOST_CALL xs_qry_res(void* s, gdkhost_xasync_block* blk, void** out)
{ (void)s; return gdkhost_xasync_get_result(blk, &k_id_xs_qry, sizeof(void*), (void*)out, NULL); }
static gdkhost_hresult GDKHOST_CALL xs_enum_prods(void* s, void* h, void* ctx, void* cb)
{ (void)s; (void)h; (void)ctx; (void)cb; return GDKHOST_S_OK; }
static bool GDKHOST_CALL xs_has_more(void* s, void* h) { (void)s; (void)h; return false; }
static gdkhost_hresult GDKHOST_CALL xs_lic_pkg_async(void* s, void* h, const char* pkg, gdkhost_xasync_block* blk)
{ (void)s; (void)h; (void)pkg; return xs_begin(blk, 'L', &k_id_xs_lic, "XStoreLicPkg"); }
static gdkhost_hresult GDKHOST_CALL xs_lic_dur_async(void* s, void* h, const char* id, gdkhost_xasync_block* blk)
{ (void)s; (void)h; (void)id; return xs_begin(blk, 'l', &k_id_xs_lic, "XStoreLicDur"); }
static gdkhost_hresult GDKHOST_CALL xs_lic_res(void* s, gdkhost_xasync_block* blk, void** out)
{ (void)s; return gdkhost_xasync_get_result(blk, &k_id_xs_lic, sizeof(void*), (void*)out, NULL); }
static bool GDKHOST_CALL xs_is_lic_valid(void* s, void* lic)
{ (void)s; return lic == (void*)&g_xstore_lic_valid; }
static gdkhost_hresult GDKHOST_CALL xs_glic_async(void* s, void* h, gdkhost_xasync_block* blk)
{ (void)s; (void)h; return xs_begin(blk, 'G', &k_id_xs_glic, "XStoreGameLicense"); }
static gdkhost_hresult GDKHOST_CALL xs_glic_res(void* s, gdkhost_xasync_block* blk, void* out)
{ (void)s; return gdkhost_xasync_get_result(blk, &k_id_xs_glic, sizeof(xstore_game_license), out, NULL); }
static gdkhost_hresult GDKHOST_CALL xs_status(void* s, gdkhost_xasync_block* blk)
{ (void)s; return gdkhost_xasync_get_status(blk, false); }
static gdkhost_hresult GDKHOST_CALL xs_reg(void* s, void* h, void* q, void* ctx, void* cb, uint64_t* tok)
{ (void)s; (void)h; (void)q; (void)ctx; (void)cb; if (xu_w(tok, 8)) *tok = (uint64_t)InterlockedIncrement64(&g_xu_token); return GDKHOST_S_OK; }
static bool GDKHOST_CALL xs_unreg(void* s, void* h, uint64_t tok, bool wait)
{ (void)s; (void)h; (void)tok; (void)wait; return true; }
static gdkhost_hresult GDKHOST_CALL xs_notimpl(void* s) { (void)s; return GDKHOST_E_NOTIMPL; }

static void* g_xstore_vtbl[76];
static rt_object g_xstore_object = { (const void* const*)g_xstore_vtbl };

static void init_xstore_vtbl(void)
{
    int i;
    if (g_xstore_vtbl[0]) return;
    for (i = 0; i < 76; i++) g_xstore_vtbl[i] = (void*)xs_notimpl;
    g_xstore_vtbl[0] = (void*)xu_qi;
    g_xstore_vtbl[1] = (void*)xu_addref;
    g_xstore_vtbl[2] = (void*)xu_addref;
    g_xstore_vtbl[3] = (void*)xs_create_ctx;      /* 0x18 */
    g_xstore_vtbl[4] = (void*)xs_close;           /* 0x20 */
    g_xstore_vtbl[5] = (void*)xs_offline5;        /* 0x28 */
    g_xstore_vtbl[6] = (void*)xs_qry_res;         /* 0x30 */
    g_xstore_vtbl[9] = (void*)xs_entitled_async;  /* 0x48 */
    g_xstore_vtbl[10] = (void*)xs_qry_res;        /* 0x50 */
    g_xstore_vtbl[15] = (void*)xs_enum_prods;     /* 0x78 */
    g_xstore_vtbl[16] = (void*)xs_has_more;       /* 0x80 */
    g_xstore_vtbl[17] = (void*)xs_offline3;       /* 0x88 */
    g_xstore_vtbl[18] = (void*)xs_qry_res;        /* 0x90 */
    g_xstore_vtbl[19] = (void*)xs_close;          /* 0x98 */
    g_xstore_vtbl[20] = (void*)xs_lic_pkg_async;  /* 0xa0 */
    g_xstore_vtbl[21] = (void*)xs_lic_res;        /* 0xa8 */
    g_xstore_vtbl[22] = (void*)xs_is_lic_valid;   /* 0xb0 */
    g_xstore_vtbl[23] = (void*)xs_close;          /* 0xb8 */
    g_xstore_vtbl[28] = (void*)xs_glic_async;     /* 0xe0 */
    g_xstore_vtbl[29] = (void*)xs_glic_res;       /* 0xe8 */
    g_xstore_vtbl[33] = (void*)xs_offline4;       /* 0x108 */
    g_xstore_vtbl[34] = (void*)xs_status;         /* 0x110 */
    g_xstore_vtbl[55] = (void*)xs_offline3;       /* 0x1b8 */
    g_xstore_vtbl[56] = (void*)xs_status;         /* 0x1c0 */
    g_xstore_vtbl[66] = (void*)xs_reg;            /* 0x210 */
    g_xstore_vtbl[67] = (void*)xs_unreg;          /* 0x218 */
    g_xstore_vtbl[68] = (void*)xs_reg;            /* 0x220 */
    g_xstore_vtbl[69] = (void*)xs_unreg;          /* 0x228 */
    g_xstore_vtbl[71] = (void*)xs_lic_dur_async;  /* 0x238 */
    g_xstore_vtbl[72] = (void*)xs_lic_res;        /* 0x240 */
}

/* XGameSave methods (offline local stub: empty saves, 256 MiB quota, writes succeed) */
static gdkhost_hresult GDKHOST_CALL xgs_init_async(void* s, void* u, const char* cfg, bool sync, gdkhost_xasync_block* blk)
{ (void)s; (void)u; (void)cfg; (void)sync; return xs_begin(blk, 'I', &k_id_xgs_init, "XGameSaveInit"); }
static gdkhost_hresult GDKHOST_CALL xgs_init_res(void* s, gdkhost_xasync_block* blk, void** out)
{ (void)s; return gdkhost_xasync_get_result(blk, &k_id_xgs_init, sizeof(void*), (void*)out, NULL); }
static gdkhost_hresult GDKHOST_CALL xgs_quota_async(void* s, void* p, gdkhost_xasync_block* blk)
{ (void)s; (void)p; return xs_begin(blk, 'q', &k_id_xgs_quota, "XGameSaveQuota"); }
static gdkhost_hresult GDKHOST_CALL xgs_quota_res(void* s, gdkhost_xasync_block* blk, int64_t* out)
{ (void)s; return gdkhost_xasync_get_result(blk, &k_id_xgs_quota, sizeof(int64_t), (void*)out, NULL); }
static gdkhost_hresult GDKHOST_CALL xgs_del_async(void* s, void* p, const char* nm, gdkhost_xasync_block* blk)
{ (void)s; (void)p; (void)nm; return xs_begin(blk, 'O', &k_id_xgs_ok, "XGameSaveDel"); }
static gdkhost_hresult GDKHOST_CALL xgs_ok_res(void* s, gdkhost_xasync_block* blk)
{ (void)s; return gdkhost_xasync_get_result(blk, &k_id_xgs_ok, 0, NULL, NULL); }
static gdkhost_hresult GDKHOST_CALL xgs_enum_ok(void* s, void* p, void* a, void* b, void* c)
{ (void)s; (void)p; (void)a; (void)b; (void)c; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xgs_create_cont(void* s, void* p, const char* nm, void** out)
{ (void)s; (void)p; (void)nm; if (!xu_w(out, sizeof *out)) return GDKHOST_E_POINTER; *out = &g_xgs_cont_obj; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xgs_read_blobs(void* s, void* c, void* nms, uint32_t* cnt, size_t sz, void* out)
{ (void)s; (void)c; (void)nms; (void)cnt; (void)sz; (void)out; return XGS_BLOB_NOT_FOUND; }
static gdkhost_hresult GDKHOST_CALL xgs_read_async(void* s, void* c, void* nms, uint32_t cnt, gdkhost_xasync_block* blk)
{ (void)s; (void)c; (void)nms; (void)cnt; return xs_begin(blk, 'B', &k_id_xgs_bnf, "XGameSaveRead"); }
static gdkhost_hresult GDKHOST_CALL xgs_read_res(void* s, gdkhost_xasync_block* blk, uint32_t cnt, void* out)
{ (void)s; (void)cnt; (void)out; return gdkhost_xasync_get_result(blk, &k_id_xgs_bnf, 0, NULL, NULL); }
static gdkhost_hresult GDKHOST_CALL xgs_create_upd(void* s, void* c, const char* dn, void** out)
{ (void)s; (void)c; (void)dn; if (!xu_w(out, sizeof *out)) return GDKHOST_E_POINTER; *out = &g_xgs_upd_obj; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xgs_write_blob(void* s, void* u, const char* nm, const void* d, size_t sz)
{ (void)s; (void)u; (void)nm; (void)d; (void)sz; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xgs_del_blob(void* s, void* u, const char* nm)
{ (void)s; (void)u; (void)nm; return GDKHOST_S_OK; }
static gdkhost_hresult GDKHOST_CALL xgs_submit_async(void* s, void* u, gdkhost_xasync_block* blk)
{ (void)s; (void)u; return xs_begin(blk, 'O', &k_id_xgs_ok, "XGameSaveSubmit"); }

static void* const g_xgamesave_vtbl[30] = {
    (void*)xu_qi, (void*)xu_addref, (void*)xu_addref,
    (void*)xs_notimpl,        /* 0x18 */
    (void*)xgs_init_async,    /* 0x20 */
    (void*)xgs_init_res,      /* 0x28 */
    (void*)xs_close,          /* 0x30 */
    (void*)xs_notimpl,        /* 0x38 */
    (void*)xgs_quota_async,   /* 0x40 */
    (void*)xgs_quota_res,     /* 0x48 */
    (void*)xs_notimpl,        /* 0x50 */
    (void*)xgs_del_async,     /* 0x58 */
    (void*)xgs_ok_res,        /* 0x60 */
    (void*)xgs_enum_ok,       /* 0x68 container_info */
    (void*)xgs_enum_ok,       /* 0x70 enumerate_containers */
    (void*)xgs_enum_ok,       /* 0x78 */
    (void*)xgs_create_cont,   /* 0x80 */
    (void*)xs_close,          /* 0x88 */
    (void*)xgs_enum_ok,       /* 0x90 */
    (void*)xgs_enum_ok,       /* 0x98 enumerate_blobs */
    (void*)xgs_read_blobs,    /* 0xa0 */
    (void*)xgs_read_async,    /* 0xa8 */
    (void*)xgs_read_res,      /* 0xb0 */
    (void*)xgs_create_upd,    /* 0xb8 */
    (void*)xs_close,          /* 0xc0 */
    (void*)xgs_write_blob,    /* 0xc8 */
    (void*)xgs_del_blob,      /* 0xd0 */
    (void*)xs_notimpl,        /* 0xd8 */
    (void*)xgs_submit_async,  /* 0xe0 */
    (void*)xgs_ok_res,        /* 0xe8 */
};
static rt_object g_xgamesave_object = { (const void* const*)g_xgamesave_vtbl };

/* returns the served object for a (clsid, iid) pair, or NULL */
static void* offline_services_lookup(const gdkhost_guid* clsid, const gdkhost_guid* iid, const char** nm)
{
    if (guid_eq(clsid, &k_xstore_provider) &&
        (guid_eq(iid, &k_xstore_iid) || guid_eq(iid, &k_xstore_durables_iid))) {
        init_xstore_vtbl();
        *nm = "XStore (offline licensed)"; return &g_xstore_object;
    }
    if (guid_eq(clsid, &k_xgamesave_provider) &&
        (guid_eq(iid, &k_xgamesave_provider) || guid_eq(iid, &k_xgamesave_iid))) {
        *nm = "XGameSave (offline)"; return &g_xgamesave_object;
    }
    if (getenv("GDKHOST_NO_SPEECH_HDR") && getenv("GDKHOST_NO_SPEECH_HDR")[0] == '1') {
        /* A/B switch: refuse speech + HDR as before they were served */
    } else if (guid_eq(clsid, &k_speech_provider) && guid_eq(iid, &k_speech_iid)) {
        *nm = "Accessibility/speech (silent)"; return &g_speech_object;
    } else if (guid_eq(clsid, &k_hdr_provider) && guid_eq(iid, &k_hdr_iid)) {
        *nm = "HDR mode (SDR)"; return &g_hdr_object;
    }
    if (guid_eq(clsid, &k_xuser_provider)) {
        if (guid_eq(iid, &k_xuser_provider) || guid_eq(iid, &k_xuser_iid)) { *nm = "XUser"; return &g_xuser_object; }
        if (guid_eq(iid, &k_xuser_gamertag_iid)) { *nm = "XUser gamertag"; return &g_xuser_gamertag_object; }
    }
    if (guid_eq(clsid, &k_xuser_device_provider) && guid_eq(iid, &k_xuser_device_iid)) {
        *nm = "XUser device"; return &g_xuser_device_object;
    }
    if (guid_eq(clsid, &k_xnet_provider) &&
        (guid_eq(iid, &k_xnet_provider) || guid_eq(iid, &k_xnet_iid))) {
        *nm = "XNetworking (offline)"; return &g_xnet_object;
    }
    return NULL;
}

/* ------------------------------------------------------------------ */
/* entry points                                                       */
/* ------------------------------------------------------------------ */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_query_api_impl(
    const gdkhost_guid* clsid, const gdkhost_guid* iid, void** out)
{
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!clsid || !iid) return GDKHOST_E_POINTER;
    if (guid_eq(clsid, &k_iid_xasync) &&
        (guid_eq(iid, &k_iid_xasync) || guid_eq(iid, &k_iid_unknown))) {
        g_object.vtbl = (const void* const*)(const void*)g_vtbl;
        *out = &g_object;
        InterlockedIncrement64(&g_served);
        return GDKHOST_S_OK;
    }
    init_generic_vtbl();
    {
        int which = -1;
        if (guid_eq(clsid, &k_iid_xpackage)) which = 0;
        else if (guid_eq(clsid, &k_iid_xpls)) which = 1;
        else if (guid_eq(clsid, &k_iid_xsystem)) which = 2;
        else if (guid_eq(clsid, &k_iid_xsystem_analytics)) which = 3;
        if (which >= 0) {
            char line[96];
            *out = &g_generic[which];
            InterlockedIncrement64(&g_served);
            snprintf(line, sizeof line, "QueryApiImpl: serving %s",
                     k_generic_names[which]);
            gdkhost_log(2, line);
            return GDKHOST_S_OK;
        }
    }
    {
        const char* nm = NULL;
        void* obj = offline_services_lookup(clsid, iid, &nm);
        if (obj) {
            char line[96];
            *out = obj;
            InterlockedIncrement64(&g_served);
            snprintf(line, sizeof line, "QueryApiImpl: serving %s", nm);
            gdkhost_log(2, line);
            return GDKHOST_S_OK;
        }
    }
    InterlockedIncrement64(&g_refused);
    {
        char msg[176];
        (void)snprintf(msg, sizeof msg,
            "QueryApiImpl{%08lX-%04X-%04X-%02X%02X-%02X%02X%02X%02X%02X%02X}"
            "/{%08lX-%04X-%04X-%02X%02X-%02X%02X%02X%02X%02X%02X} refused "
            "(E_NOINTERFACE)",
            (unsigned long)clsid->data1, (unsigned)clsid->data2,
            (unsigned)clsid->data3,
            clsid->data4[0], clsid->data4[1], clsid->data4[2], clsid->data4[3],
            clsid->data4[4], clsid->data4[5], clsid->data4[6], clsid->data4[7],
            (unsigned long)iid->data1, (unsigned)iid->data2,
            (unsigned)iid->data3,
            iid->data4[0], iid->data4[1], iid->data4[2], iid->data4[3],
            iid->data4[4], iid->data4[5], iid->data4[6], iid->data4[7]);
        gdkhost_log(1, msg);
    }
    /* The Scarlett ABI expects ERROR_NOT_SUPPORTED, not E_NOINTERFACE. */
    return (gdkhost_hresult)0x80070032;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_initialize_api_impl(
    uint64_t version_a, uint64_t version_b)
{
    InterlockedIncrement64(&g_init);
    InterlockedExchange64(&g_v1, (LONG64)version_a);
    InterlockedExchange64(&g_v2, (LONG64)version_b);
    return GDKHOST_S_OK;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_initialize_api_impl_ex(
    uint64_t version_1, uint64_t version_2, uint64_t flags)
{
    InterlockedExchange64(&g_flags, (LONG64)flags);
    return gdkhost_rt_initialize_api_impl(version_1, version_2);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_initialize_api_impl_ex2(
    uint64_t version_1, uint64_t version_2, uint64_t flags, const void* options)
{
    (void)options; /* layout unrecovered: never read */
    return gdkhost_rt_initialize_api_impl_ex(version_1, version_2, flags);
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_uninitialize_api_impl(void)
{
    InterlockedIncrement64(&g_uninit);
    return GDKHOST_S_OK;
}

GDKHOST_API void GDKHOST_CALL gdkhost_rt_xerror_report(gdkhost_hresult hr, const char* message)
{
    gdkhost_xerror_report(hr, message);
}

GDKHOST_API void* GDKHOST_CALL gdkhost_rt_get_proc(const char* name)
{
    static const struct { const char* name; rt_slot fn; } map[] = {
        { "QueryApiImpl",         { .fn = (void (*)(void))gdkhost_rt_query_api_impl } },
        { "InitializeApiImpl",    { .fn = (void (*)(void))gdkhost_rt_initialize_api_impl } },
        { "InitializeApiImplEx",  { .fn = (void (*)(void))gdkhost_rt_initialize_api_impl_ex } },
        { "InitializeApiImplEx2", { .fn = (void (*)(void))gdkhost_rt_initialize_api_impl_ex2 } },
        { "UninitializeApiImpl",  { .fn = (void (*)(void))gdkhost_rt_uninitialize_api_impl } },
        { "XErrorReport",         { .fn = (void (*)(void))gdkhost_rt_xerror_report } },
    };
    if (!name) return NULL;
    for (size_t i = 0; i < GDKHOST_COUNTOF(map); ++i)
        if (strcmp(map[i].name, name) == 0) return (void*)map[i].fn.p;
    return NULL;
}

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_rt_provider_get_stats(gdkhost_rt_provider_stats* s)
{
    if (!s) return GDKHOST_E_POINTER;
    if (s->struct_size != 0 && s->struct_size < sizeof *s) return GDKHOST_E_INVALIDARG;
    s->struct_size = (uint32_t)sizeof *s;
    s->version = 1;
    s->queries_served = (uint64_t)g_served;
    s->queries_refused = (uint64_t)g_refused;
    s->initialize_calls = (uint64_t)g_init;
    s->uninitialize_calls = (uint64_t)g_uninit;
    s->unknown_slot_calls = (uint64_t)g_unknown_slot;
    s->last_version_1 = (uint64_t)g_v1;
    s->last_version_2 = (uint64_t)g_v2;
    s->last_flags = (uint64_t)g_flags;
    return GDKHOST_S_OK;
}
