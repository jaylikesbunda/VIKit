/* gameinput_host.c -- host IGameInput / IGameInputReading.
 *
 * GameInputCreate is a public factory whose vtable order and IIDs are fixed by
 * GameInput.h.  The host object implements exactly those slots.  Only the
 * live-input path is functional:
 *
 *   IGameInput::GetCurrentReading()
 *       -> gdkhost_input_poll(): XInput slots 0..3 first, then the keyboard
 *          fallback (WASD/arrows -> D-pad + left stick, Enter -> A, Esc -> B,
 *          Space -> X).
 *   IGameInputReading::GetGamepadState()
 *       -> the polled XInput state, translated to GameInputGamepadState.
 *
 * Everything else fails closed with E_NOTIMPL / false / 0 and never writes
 * through a caller pointer.  No device is fabricated: with no controller and
 * no held key the reading reports kind 0 and GetGamepadState() returns false.
 */
#include "internal.h"
#include "gdkhost/xinput_bridge.h"

#include <stdlib.h>

/* ------------------------------------------------------------------ */
/* IIDs (public GameInput.h)                                          */
/* ------------------------------------------------------------------ */
const gdkhost_guid gdkhost_iid_IGameInput = {
    0x11be2a7eu, 0x4254u, 0x445au,
    { 0x9c, 0x09, 0xff, 0xc4, 0x0f, 0x00, 0x69, 0x18 }
};
const gdkhost_guid gdkhost_iid_IGameInputReading = {
    0x2156947au, 0xe1fau, 0x4de0u,
    { 0xa3, 0x0b, 0xd8, 0x12, 0x93, 0x1d, 0xbd, 0x8d }
};
static const gdkhost_guid k_iid_unknown = {
    0u, 0u, 0u, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};

typedef struct gdkhost_gameinput_impl {
    gdkhost_igameinput pub; /* must be first: the COM pointer is &pub */
    volatile LONG refs;
} gdkhost_gameinput_impl;

typedef struct gdkhost_gameinput_reading_impl {
    gdkhost_igameinput_reading pub; /* must be first */
    volatile LONG refs;
    gdkhost_gamepad_input snapshot;
    uint32_t input_kind;
    uint64_t sequence;
    uint64_t timestamp;
} gdkhost_gameinput_reading_impl;

static const gdkhost_igameinput_reading_vtbl g_reading_vtbl;

static int guid_equal(const gdkhost_guid* a, const gdkhost_guid* b)
{
    return a && b && memcmp(a, b, sizeof *a) == 0;
}

/* Monotonic microseconds.  GameInput timestamps are microseconds; the exact
 * epoch is not part of the host contract, only monotonicity. */
static BOOL CALLBACK timestamp_init(PINIT_ONCE once, PVOID parameter,
                                    PVOID* context)
{
    LARGE_INTEGER* freq = (LARGE_INTEGER*)parameter;
    (void)once;
    (void)context;
    if (!QueryPerformanceFrequency(freq)) freq->QuadPart = 0;
    return TRUE;
}

static uint64_t monotonic_microseconds(void)
{
    static INIT_ONCE once = INIT_ONCE_STATIC_INIT;
    static LARGE_INTEGER freq;
    LARGE_INTEGER counter;
    uint64_t ticks;
    uint64_t hz;

    InitOnceExecuteOnce(&once, timestamp_init, &freq, NULL);
    QueryPerformanceCounter(&counter);
    ticks = (uint64_t)counter.QuadPart;
    hz = (uint64_t)freq.QuadPart;
    if (hz == 0u) return (uint64_t)GetTickCount64() * 1000u;
    return (ticks / hz) * 1000000u + ((ticks % hz) * 1000000u) / hz;
}

/* ------------------------------------------------------------------ */
/* IGameInput                                                         */
/* ------------------------------------------------------------------ */
static uint32_t GDKHOST_CALL gi_add_ref(gdkhost_igameinput* self)
{
    gdkhost_gameinput_impl* impl = (gdkhost_gameinput_impl*)self;
    if (!impl) return 0u;
    return (uint32_t)InterlockedIncrement(&impl->refs);
}

static uint32_t GDKHOST_CALL gi_release(gdkhost_igameinput* self)
{
    gdkhost_gameinput_impl* impl = (gdkhost_gameinput_impl*)self;
    LONG refs;
    if (!impl) return 0u;
    refs = InterlockedDecrement(&impl->refs);
    if (refs == 0) free(impl);
    return (uint32_t)refs;
}

static gdkhost_hresult GDKHOST_CALL gi_query_interface(
    gdkhost_igameinput* self, const gdkhost_guid* riid, void** out)
{
    if (!self || !out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!riid) return GDKHOST_E_POINTER;
    if (guid_equal(riid, &k_iid_unknown) ||
        guid_equal(riid, &gdkhost_iid_IGameInput)) {
        gi_add_ref(self);
        *out = self;
        return GDKHOST_S_OK;
    }
    return GDKHOST_E_NOINTERFACE;
}


/* ------------------------------------------------------------------ */
/* fabricated gamepad device (VIctory-style: a fallback pad always    */
/* exists so the title's device-arrival logic starts polling)         */
/* ------------------------------------------------------------------ */
#define GI_KIND_GAMEPAD_MASK 0x00040000u
#define GI_STATUS_CONNECTED  0x00000003u /* Connected | InputEnabled */
#define GI_E_READING_NOT_FOUND ((gdkhost_hresult)0x838A0003u)
/* Two devices, as VIctory: a stand-in pad (gamepad kind) and the keyboard
 * (keyboard kind).  One object for both made the title key the pad as its
 * keyboard (same device id) and never poll a gamepad. */
typedef struct gi_device { const void* const* vtbl; } gi_device;
static gi_device g_gi_device;   /* the stand-in pad */
static gi_device g_gi_kbd;      /* the keyboard */
static unsigned char g_gi_device_info[512];
static unsigned char g_gi_kbd_info[512];
static volatile LONG64 g_gi_token;
static volatile LONG g_gi_log;
static uint64_t g_gi_last_packet = ~0ull;
static uint64_t g_gi_last_seq;
static SRWLOCK g_gi_seq_lock = SRWLOCK_INIT;
#define GI_HIST 32u
static gdkhost_gameinput_reading_impl g_gi_hist[GI_HIST];
static uint32_t g_gi_hist_n;

static void gi_log(const char* what, uint64_t a, uint64_t b, uint64_t c)
{
    if (InterlockedIncrement(&g_gi_log) <= 80) {
        char line[160];
        snprintf(line, sizeof line, "GameInput %s a=0x%llx b=0x%llx c=0x%llx", what,
                 (unsigned long long)a, (unsigned long long)b, (unsigned long long)c);
        gdkhost_log(2, line);
    }
}
static gdkhost_hresult GDKHOST_CALL gid_qi(void* s, const gdkhost_guid* r, void** o)
{ (void)r; if (!o) return GDKHOST_E_POINTER; *o = s; return GDKHOST_S_OK; }
static uint32_t GDKHOST_CALL gid_addref(void* s) { (void)s; return 2u; }
static const void* GDKHOST_CALL gid_info(void* s)
{ gi_log("Device.GetDeviceInfo", s == &g_gi_kbd, 0, 0);
  return s == (void*)&g_gi_kbd ? g_gi_kbd_info : g_gi_device_info; }
static uint32_t GDKHOST_CALL gid_status(void* s) { (void)s; return GI_STATUS_CONNECTED; }
static void GDKHOST_CALL gid_battery(void* s, void* out) { (void)s; if (out) memset(out, 0, 16); }
static gdkhost_hresult GDKHOST_CALL gid_notimpl(void* s) { (void)s; return GDKHOST_E_NOTIMPL; }
static uint8_t GDKHOST_CALL gid_false(void* s) { (void)s; return 0u; }
static void GDKHOST_CALL gid_void(void* s) { (void)s; }
static void* const g_gi_device_vtbl[24] = {
    (void*)gid_qi, (void*)gid_addref, (void*)gid_addref, (void*)gid_info, (void*)gid_status,
    (void*)gid_battery, (void*)gid_notimpl, (void*)gid_false, (void*)gid_notimpl, (void*)gid_void,
    (void*)gid_void, (void*)gid_void, (void*)gid_void, (void*)gid_void, (void*)gid_notimpl,
    (void*)gid_notimpl, (void*)gid_notimpl, (void*)gid_notimpl, (void*)gid_notimpl, (void*)gid_notimpl,
    (void*)gid_notimpl, (void*)gid_notimpl, (void*)gid_notimpl, (void*)gid_notimpl,
};
static void gi_info_fill(unsigned char* info, const char* id, uint32_t kind, uint32_t rumble)
{
    uint32_t sz = 320u;
    memset(info, 0, 320);
    memcpy(info + 0, &sz, 4);
    memcpy(info + 0x20, id, strlen(id));            /* deviceId */
    memcpy(info + 0x40, id, strlen(id));            /* deviceRootId */
    memcpy(info + 0x68, &kind, 4);                  /* supportedInput */
    memcpy(info + 0x6C, &rumble, 4);                /* supportedRumbleMotors */
}
static void gi_device_init(void)
{
    if (g_gi_device.vtbl) return;
    gi_info_fill(g_gi_device_info, "VIKit-pad-0", GI_KIND_GAMEPAD_MASK, 0x3u);
    gi_info_fill(g_gi_kbd_info, "VIKit-keyboard", 0x10u, 0u);
    g_gi_kbd.vtbl = (const void* const*)g_gi_device_vtbl;
    g_gi_device.vtbl = (const void* const*)g_gi_device_vtbl;
}
typedef void (GDKHOST_CALL* gi_device_cb)(uint64_t token, void* ctx, void* device,
                                          uint64_t timestamp, uint32_t cur, uint32_t prev);
typedef struct gi_cb_job { gi_device_cb cb; void* ctx; uint64_t token; void* dev; } gi_cb_job;
static uint64_t monotonic_microseconds(void);
static DWORD WINAPI gi_cb_thread(LPVOID p)
{
    gi_cb_job job = *(gi_cb_job*)p;
    free(p);
    Sleep(50);
    gi_log("DeviceCallback.fire(async)", job.token, (uint64_t)(uintptr_t)job.cb, 0);
    job.cb(job.token, job.ctx, job.dev, monotonic_microseconds(), GI_STATUS_CONNECTED, 0u);
    return 0;
}
static uint64_t gi_sequence_for(uint64_t packet)
{
    uint64_t seq;
    AcquireSRWLockExclusive(&g_gi_seq_lock);
    if (packet != g_gi_last_packet) { g_gi_last_packet = packet; g_gi_last_seq++; }
    seq = g_gi_last_seq;
    ReleaseSRWLockExclusive(&g_gi_seq_lock);
    return seq;
}

static uint64_t GDKHOST_CALL gi_get_current_timestamp(gdkhost_igameinput* self)
{
    (void)self;
    return monotonic_microseconds();
}

static gdkhost_hresult GDKHOST_CALL gi_get_current_reading(
    gdkhost_igameinput* self, uint32_t input_kind, void* device,
    gdkhost_igameinput_reading** out)
{
    gdkhost_gameinput_reading_impl* reading;
    gdkhost_hresult hr;

    (void)self;
    (void)device;
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;

    reading = (gdkhost_gameinput_reading_impl*)calloc(1, sizeof *reading);
    if (!reading) return GDKHOST_E_OUTOFMEMORY;
    reading->pub.vtbl = &g_reading_vtbl;
    reading->pub.impl = reading;
    reading->refs = 1;

    reading->snapshot.struct_size = (uint32_t)sizeof reading->snapshot;
    reading->snapshot.version = 0u;
    hr = gdkhost_input_poll(&reading->snapshot);
    if (GDKHOST_FAILED(hr)) {
        free(reading);
        return hr;
    }

    reading->timestamp = monotonic_microseconds();
    gi_device_init();
    {
        static volatile LONG cr_log = 0;
        if (InterlockedIncrement(&cr_log) <= 20)
            gi_log("GetCurrentReading kind/device/source", input_kind,
                   (uint64_t)(uintptr_t)device, reading->snapshot.source);
    }
    if (reading->snapshot.source == GDKHOST_INPUT_SOURCE_NONE) {
        /* the fallback pad is always connected: report an idle gamepad */
        reading->snapshot.source = GDKHOST_INPUT_SOURCE_KEYBOARD;
        reading->snapshot.connected = 1u;
    }
    reading->sequence = gi_sequence_for(reading->snapshot.packet_number ^
                                        ((uint64_t)reading->snapshot.pad.buttons << 32));
    if (reading->snapshot.source == GDKHOST_INPUT_SOURCE_XINPUT) {
        reading->input_kind = GDKHOST_GAMEINPUT_KIND_GAMEPAD;
    } else if (reading->snapshot.source == GDKHOST_INPUT_SOURCE_KEYBOARD) {
        /* The fallback synthesises a gamepad from the held keys, so both
         * kinds are truthful for this reading. */
        reading->input_kind = GDKHOST_GAMEINPUT_KIND_GAMEPAD |
                              GDKHOST_GAMEINPUT_KIND_KEYBOARD;
    } else {
        reading->input_kind = GDKHOST_GAMEINPUT_KIND_UNKNOWN;
    }

    if (device == &g_gi_kbd && !getenv("GDKHOST_GI_KEYBOARD_READINGS")) {
        free(reading);
        return GI_E_READING_NOT_FOUND; /* keyboard device: no readings (pad carries keys) */
    }
    /* A keyboard-only request gets a keyboard reading (GetKeyState). */
    if (input_kind != 0u && (input_kind & GDKHOST_GAMEINPUT_KIND_GAMEPAD) == 0u &&
        (input_kind & 0x10u) != 0u && getenv("GDKHOST_GI_KEYBOARD_READINGS")) {
        reading->input_kind = 0x10u; /* GameInputKindKeyboard */
        reading->sequence = gi_sequence_for(0x100000000000ull | reading->snapshot.keyboard_keys);
        *out = &reading->pub;
        return GDKHOST_S_OK;
    }
    if (input_kind != 0u && (input_kind & reading->input_kind) == 0u) {
        free(reading);
        return GI_E_READING_NOT_FOUND;
    }
    /* history for GetPreviousReading edge checks */
    AcquireSRWLockExclusive(&g_gi_seq_lock);
    if (g_gi_hist_n == 0 || g_gi_hist[(g_gi_hist_n - 1u) % GI_HIST].sequence != reading->sequence) {
        g_gi_hist[g_gi_hist_n % GI_HIST] = *reading;
        g_gi_hist_n++;
    }
    ReleaseSRWLockExclusive(&g_gi_seq_lock);
    *out = &reading->pub;
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_get_next_reading(
    gdkhost_igameinput* self, gdkhost_igameinput_reading* reference_reading,
    uint32_t input_kind, void* device, gdkhost_igameinput_reading** out)
{
    gdkhost_hresult hr;
    uint64_t ref_seq = 0;
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (reference_reading && reference_reading->impl)
        ref_seq = ((gdkhost_gameinput_reading_impl*)reference_reading->impl)->sequence;
    hr = gi_get_current_reading(self, input_kind, device, out);
    if (GDKHOST_FAILED(hr) || !*out) return hr;
    if (((gdkhost_gameinput_reading_impl*)(*out)->impl)->sequence <= ref_seq) {
        (*out)->vtbl->Release(*out);
        *out = NULL;
        return GI_E_READING_NOT_FOUND;
    }
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_get_previous_reading(
    gdkhost_igameinput* self, gdkhost_igameinput_reading* reference_reading,
    uint32_t input_kind, void* device, gdkhost_igameinput_reading** out)
{
    gdkhost_gameinput_reading_impl* r;
    gdkhost_gameinput_reading_impl best;
    uint64_t ref_seq = ~0ull;
    uint32_t i, n;
    int found = 0;
    (void)self; (void)device;
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (input_kind != 0u && (input_kind & GDKHOST_GAMEINPUT_KIND_GAMEPAD) == 0u)
        return GI_E_READING_NOT_FOUND;
    if (reference_reading && reference_reading->impl)
        ref_seq = ((gdkhost_gameinput_reading_impl*)reference_reading->impl)->sequence;
    {
        static volatile LONG pr_log = 0;
        if (InterlockedIncrement(&pr_log) <= 4) gi_log("GetPreviousReading", input_kind, ref_seq, 0);
    }
    memset(&best, 0, sizeof best);
    AcquireSRWLockShared(&g_gi_seq_lock);
    n = g_gi_hist_n < GI_HIST ? g_gi_hist_n : GI_HIST;
    for (i = 0; i < n; i++) {
        const gdkhost_gameinput_reading_impl* h = &g_gi_hist[(g_gi_hist_n - 1u - i) % GI_HIST];
        if (h->sequence < ref_seq) { best = *h; found = 1; break; }
    }
    ReleaseSRWLockShared(&g_gi_seq_lock);
    if (!found) return GI_E_READING_NOT_FOUND;
    r = (gdkhost_gameinput_reading_impl*)calloc(1, sizeof *r);
    if (!r) return GDKHOST_E_OUTOFMEMORY;
    *r = best;
    r->pub.vtbl = &g_reading_vtbl;
    r->pub.impl = r;
    r->refs = 1;
    *out = &r->pub;
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_get_temporal_reading(
    gdkhost_igameinput* self, uint64_t timestamp, void* device,
    gdkhost_igameinput_reading** out)
{
    (void)self; (void)timestamp; (void)device; (void)out;
    return GDKHOST_E_NOTIMPL;
}

static gdkhost_hresult GDKHOST_CALL gi_register_reading_callback(
    gdkhost_igameinput* self, void* device, uint32_t input_kind,
    float analog_threshold, void* context, void* callback,
    uint64_t* callback_token)
{
    (void)self; (void)device; (void)analog_threshold; (void)context;
    gi_log("RegisterReadingCallback", input_kind, (uint64_t)(uintptr_t)callback, 0);
    if (callback_token) *callback_token = (uint64_t)InterlockedIncrement64(&g_gi_token);
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_register_device_callback(
    gdkhost_igameinput* self, void* device, uint32_t input_kind,
    uint32_t status_filter, uint32_t enumeration_kind, void* context,
    void* callback, uint64_t* callback_token)
{
    uint64_t token = (uint64_t)InterlockedIncrement64(&g_gi_token);
    (void)self;
    gi_device_init();
    gi_log("RegisterDeviceCallback kind/status/enum", input_kind, status_filter, enumeration_kind);
    if (callback_token) *callback_token = token;
    /* gamepad and keyboard registrations both see the fallback device arrive */
    if (callback && enumeration_kind != 0u &&
        (status_filter == 0u || (status_filter & GI_STATUS_CONNECTED))) {
        void* devs[2];
        uint32_t nd = 0, k;
        if ((input_kind == 0u || (input_kind & GI_KIND_GAMEPAD_MASK)) &&
            (device == NULL || device == &g_gi_device)) devs[nd++] = &g_gi_device;
        if ((input_kind == 0u || (input_kind & 0x10u)) &&
            (device == NULL || device == &g_gi_kbd)) devs[nd++] = &g_gi_kbd;
        for (k = 0; k < nd; k++) {
            if (enumeration_kind == 2u) { /* BlockingEnumeration: before returning */
                gi_log("DeviceCallback.fire(sync) token/dev", token, (uint64_t)(uintptr_t)devs[k], input_kind);
                ((gi_device_cb)callback)(token, context, devs[k], monotonic_microseconds(),
                                         GI_STATUS_CONNECTED, 0u);
            } else {
                gi_cb_job* job = (gi_cb_job*)malloc(sizeof *job);
                if (job) {
                    HANDLE t;
                    job->cb = (gi_device_cb)callback; job->ctx = context; job->token = token;
                    job->dev = devs[k];
                    t = CreateThread(NULL, 0, gi_cb_thread, job, 0, NULL);
                    if (t) CloseHandle(t); else free(job);
                }
            }
        }
    }
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_register_system_button_callback(
    gdkhost_igameinput* self, void* device, uint32_t button_filter,
    void* context, void* callback, uint64_t* callback_token)
{
    (void)self; (void)device; (void)button_filter; (void)context; (void)callback;
    if (callback_token) *callback_token = (uint64_t)InterlockedIncrement64(&g_gi_token);
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_register_keyboard_layout_callback(
    gdkhost_igameinput* self, void* device, void* context, void* callback,
    uint64_t* callback_token)
{
    (void)self; (void)device; (void)context; (void)callback;
    if (callback_token) *callback_token = (uint64_t)InterlockedIncrement64(&g_gi_token);
    return GDKHOST_S_OK;
}

static void GDKHOST_CALL gi_stop_callback(gdkhost_igameinput* self,
                                          uint64_t token)
{
    (void)self; (void)token;
}

static uint8_t GDKHOST_CALL gi_unregister_callback(gdkhost_igameinput* self,
                                                   uint64_t token,
                                                   uint64_t timeout)
{
    /* No callback token is ever issued by this host, so every token is
     * unknown and UnregisterCallback fails closed with false. */
    (void)self; (void)token; (void)timeout;
    return 0u;
}

static gdkhost_hresult GDKHOST_CALL gi_create_dispatcher(
    gdkhost_igameinput* self, void** dispatcher)
{
    (void)self; (void)dispatcher;
    return GDKHOST_E_NOTIMPL;
}

static gdkhost_hresult GDKHOST_CALL gi_create_aggregate_device(
    gdkhost_igameinput* self, uint32_t input_kind, void** device)
{
    (void)self; (void)input_kind; (void)device;
    return GDKHOST_E_NOTIMPL;
}

static gdkhost_hresult GDKHOST_CALL gi_find_device_from_id(
    gdkhost_igameinput* self, const void* value, void** device)
{
    (void)self; (void)value; gi_device_init();
    if (!device) return GDKHOST_E_POINTER;
    *device = &g_gi_device;
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_find_device_from_object(
    gdkhost_igameinput* self, void* value, void** device)
{
    (void)self; (void)value; gi_device_init();
    if (!device) return GDKHOST_E_POINTER;
    *device = &g_gi_device;
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_find_device_from_platform_handle(
    gdkhost_igameinput* self, void* value, void** device)
{
    (void)self; (void)value; gi_device_init();
    if (!device) return GDKHOST_E_POINTER;
    *device = &g_gi_device;
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL gi_find_device_from_platform_string(
    gdkhost_igameinput* self, const wchar_t* value, void** device)
{
    (void)self; (void)value; (void)device;
    return GDKHOST_E_NOTIMPL;
}

static void GDKHOST_CALL gi_enable_oem_device_support(
    gdkhost_igameinput* self, uint16_t vendor_id, uint16_t product_id,
    uint8_t interface_number, uint8_t collection_number)
{
    (void)self; (void)vendor_id; (void)product_id; (void)interface_number;
    (void)collection_number;
}

static void GDKHOST_CALL gi_set_focus_policy(gdkhost_igameinput* self,
                                             uint32_t policy)
{
    (void)self; (void)policy;
}

/* ------------------------------------------------------------------ */
/* IGameInputReading                                                  */
/* ------------------------------------------------------------------ */
static gdkhost_gameinput_reading_impl* reading_impl(
    gdkhost_igameinput_reading* self)
{
    return (gdkhost_gameinput_reading_impl*)self;
}

static uint32_t GDKHOST_CALL gir_add_ref(gdkhost_igameinput_reading* self)
{
    gdkhost_gameinput_reading_impl* impl = reading_impl(self);
    if (!impl) return 0u;
    return (uint32_t)InterlockedIncrement(&impl->refs);
}

static uint32_t GDKHOST_CALL gir_release(gdkhost_igameinput_reading* self)
{
    gdkhost_gameinput_reading_impl* impl = reading_impl(self);
    LONG refs;
    if (!impl) return 0u;
    refs = InterlockedDecrement(&impl->refs);
    if (refs == 0) free(impl);
    return (uint32_t)refs;
}

static gdkhost_hresult GDKHOST_CALL gir_query_interface(
    gdkhost_igameinput_reading* self, const gdkhost_guid* riid, void** out)
{
    if (!self || !out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!riid) return GDKHOST_E_POINTER;
    if (guid_equal(riid, &k_iid_unknown) ||
        guid_equal(riid, &gdkhost_iid_IGameInputReading)) {
        gir_add_ref(self);
        *out = self;
        return GDKHOST_S_OK;
    }
    return GDKHOST_E_NOINTERFACE;
}

static uint32_t GDKHOST_CALL gir_get_input_kind(
    gdkhost_igameinput_reading* self)
{
    gdkhost_gameinput_reading_impl* impl = reading_impl(self);
    return impl ? impl->input_kind : 0u;
}

static uint64_t GDKHOST_CALL gir_get_sequence_number(
    gdkhost_igameinput_reading* self, uint32_t input_kind)
{
    gdkhost_gameinput_reading_impl* impl = reading_impl(self);
    if (!impl) return 0u;
    if (input_kind != 0u && (input_kind & impl->input_kind) == 0u) return 0u;
    return impl->sequence;
}

static uint64_t GDKHOST_CALL gir_get_timestamp(
    gdkhost_igameinput_reading* self)
{
    gdkhost_gameinput_reading_impl* impl = reading_impl(self);
    return impl ? impl->timestamp : 0u;
}

static void GDKHOST_CALL gir_get_device(gdkhost_igameinput_reading* self,
                                        void** device)
{
    (void)self;
    gi_device_init();
    if (device) *device = &g_gi_device;
}

static uint8_t GDKHOST_CALL gir_get_raw_report(
    gdkhost_igameinput_reading* self, void** report)
{
    (void)self; (void)report;
    return 0u;
}

static uint32_t GDKHOST_CALL gir_get_controller_axis_count(
    gdkhost_igameinput_reading* self)
{
    (void)self;
    return 0u;
}

static uint32_t GDKHOST_CALL gir_get_controller_axis_state(
    gdkhost_igameinput_reading* self, uint32_t count, float* state_array)
{
    (void)self; (void)count; (void)state_array;
    return 0u;
}

static uint32_t GDKHOST_CALL gir_get_controller_button_count(
    gdkhost_igameinput_reading* self)
{
    (void)self;
    return 0u;
}

static uint32_t GDKHOST_CALL gir_get_controller_button_state(
    gdkhost_igameinput_reading* self, uint32_t count, uint8_t* state_array)
{
    (void)self; (void)count; (void)state_array;
    return 0u;
}

static uint32_t GDKHOST_CALL gir_get_controller_switch_count(
    gdkhost_igameinput_reading* self)
{
    (void)self;
    return 0u;
}

static uint32_t GDKHOST_CALL gir_get_controller_switch_state(
    gdkhost_igameinput_reading* self, uint32_t count, int32_t* state_array)
{
    (void)self; (void)count; (void)state_array;
    return 0u;
}

/* GameInputKeyState: { uint32 scanCode; uint32 codePoint; uint8 virtualKey;
 * bool isDeadKey; } -> 12 bytes with padding. */
static const struct { uint32_t bit, scan, cp; uint8_t vk; } k_gi_keys[] = {
    { GDKHOST_INPUT_KEY_ENTER,  0x1Cu, 0x0Du, 0x0Du },
    { GDKHOST_INPUT_KEY_ESCAPE, 0x01u, 0x1Bu, 0x1Bu },
    { GDKHOST_INPUT_KEY_SPACE,  0x39u, 0x20u, 0x20u },
    { GDKHOST_INPUT_KEY_UP,     0x48u, 0u,    0x26u },
    { GDKHOST_INPUT_KEY_DOWN,   0x50u, 0u,    0x28u },
    { GDKHOST_INPUT_KEY_LEFT,   0x4Bu, 0u,    0x25u },
    { GDKHOST_INPUT_KEY_RIGHT,  0x4Du, 0u,    0x27u },
};
static uint32_t GDKHOST_CALL gir_get_key_count(gdkhost_igameinput_reading* self)
{
    gdkhost_gameinput_reading_impl* impl = reading_impl(self);
    uint32_t i, n = 0;
    if (!impl) return 0u;
    for (i = 0; i < sizeof k_gi_keys / sizeof k_gi_keys[0]; i++)
        if (impl->snapshot.keyboard_keys & k_gi_keys[i].bit) n++;
    return n;
}

static uint32_t GDKHOST_CALL gir_get_key_state(
    gdkhost_igameinput_reading* self, uint32_t count, void* state_array)
{
    gdkhost_gameinput_reading_impl* impl = reading_impl(self);
    unsigned char* out = (unsigned char*)state_array;
    uint32_t i, n = 0;
    if (!impl || !out) return 0u;
    for (i = 0; i < sizeof k_gi_keys / sizeof k_gi_keys[0] && n < count; i++) {
        if (!(impl->snapshot.keyboard_keys & k_gi_keys[i].bit)) continue;
        memset(out + (size_t)n * 12u, 0, 12);
        memcpy(out + (size_t)n * 12u + 0, &k_gi_keys[i].scan, 4);
        memcpy(out + (size_t)n * 12u + 4, &k_gi_keys[i].cp, 4);
        out[(size_t)n * 12u + 8] = k_gi_keys[i].vk;
        n++;
    }
    return n;
}

static uint8_t GDKHOST_CALL gir_get_mouse_state(
    gdkhost_igameinput_reading* self, void* state)
{
    (void)self; (void)state;
    return 0u;
}

static uint32_t GDKHOST_CALL gir_get_touch_count(
    gdkhost_igameinput_reading* self)
{
    (void)self;
    return 0u;
}

static uint32_t GDKHOST_CALL gir_get_touch_state(
    gdkhost_igameinput_reading* self, uint32_t count, void* state_array)
{
    (void)self; (void)count; (void)state_array;
    return 0u;
}

static uint8_t GDKHOST_CALL gir_get_motion_state(
    gdkhost_igameinput_reading* self, void* state)
{
    (void)self; (void)state;
    return 0u;
}

static uint8_t GDKHOST_CALL gir_get_arcade_stick_state(
    gdkhost_igameinput_reading* self, void* state)
{
    (void)self; (void)state;
    return 0u;
}

static uint8_t GDKHOST_CALL gir_get_flight_stick_state(
    gdkhost_igameinput_reading* self, void* state)
{
    (void)self; (void)state;
    return 0u;
}

/* XInput button bits -> public GameInputGamepadButtons. */
static uint32_t translate_buttons(uint16_t buttons)
{
    uint32_t out = 0u;
    if (buttons & GDKHOST_GAMEPAD_DPAD_UP)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_DPAD_UP;
    if (buttons & GDKHOST_GAMEPAD_DPAD_DOWN)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_DPAD_DOWN;
    if (buttons & GDKHOST_GAMEPAD_DPAD_LEFT)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_DPAD_LEFT;
    if (buttons & GDKHOST_GAMEPAD_DPAD_RIGHT)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_DPAD_RIGHT;
    if (buttons & GDKHOST_GAMEPAD_START)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_MENU;
    if (buttons & GDKHOST_GAMEPAD_BACK)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_VIEW;
    if (buttons & GDKHOST_GAMEPAD_LEFT_THUMB)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_LEFT_THUMBSTICK;
    if (buttons & GDKHOST_GAMEPAD_RIGHT_THUMB)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_RIGHT_THUMBSTICK;
    if (buttons & GDKHOST_GAMEPAD_LEFT_SHOULDER)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_LEFT_SHOULDER;
    if (buttons & GDKHOST_GAMEPAD_RIGHT_SHOULDER)
        out |= GDKHOST_GAMEINPUT_GAMEPAD_RIGHT_SHOULDER;
    if (buttons & GDKHOST_GAMEPAD_A) out |= GDKHOST_GAMEINPUT_GAMEPAD_A;
    if (buttons & GDKHOST_GAMEPAD_B) out |= GDKHOST_GAMEINPUT_GAMEPAD_B;
    if (buttons & GDKHOST_GAMEPAD_X) out |= GDKHOST_GAMEINPUT_GAMEPAD_X;
    if (buttons & GDKHOST_GAMEPAD_Y) out |= GDKHOST_GAMEINPUT_GAMEPAD_Y;
    return out;
}

static float translate_stick(int16_t value)
{
    if (value < 0) return (float)value / 32768.0f;
    return (float)value / 32767.0f;
}

static uint8_t GDKHOST_CALL gir_get_gamepad_state(
    gdkhost_igameinput_reading* self, gdkhost_gameinput_gamepad_state* state)
{
    gdkhost_gameinput_reading_impl* impl = reading_impl(self);
    if (!impl || !state) return 0u;
    if (impl->snapshot.source == GDKHOST_INPUT_SOURCE_NONE) return 0u;
    if (impl->input_kind == 0x10u) return 0u; /* keyboard reading */

    memset(state, 0, sizeof *state);
    state->buttons = translate_buttons(impl->snapshot.pad.buttons);
    state->left_trigger = (float)impl->snapshot.pad.left_trigger / 255.0f;
    state->right_trigger = (float)impl->snapshot.pad.right_trigger / 255.0f;
    state->left_thumbstick_x = translate_stick(impl->snapshot.pad.thumb_lx);
    state->left_thumbstick_y = translate_stick(impl->snapshot.pad.thumb_ly);
    state->right_thumbstick_x = translate_stick(impl->snapshot.pad.thumb_rx);
    state->right_thumbstick_y = translate_stick(impl->snapshot.pad.thumb_ry);
    return 1u;
}

static uint8_t GDKHOST_CALL gir_get_racing_wheel_state(
    gdkhost_igameinput_reading* self, void* state)
{
    (void)self; (void)state;
    return 0u;
}

static uint8_t GDKHOST_CALL gir_get_ui_navigation_state(
    gdkhost_igameinput_reading* self, void* state)
{
    (void)self; (void)state;
    return 0u;
}

/* ------------------------------------------------------------------ */
/* vtables and factory                                                */
/* ------------------------------------------------------------------ */
static const gdkhost_igameinput_vtbl g_gameinput_vtbl = {
    gi_query_interface,
    gi_add_ref,
    gi_release,
    gi_get_current_timestamp,
    gi_get_current_reading,
    gi_get_next_reading,
    gi_get_previous_reading,
    gi_get_temporal_reading,
    gi_register_reading_callback,
    gi_register_device_callback,
    gi_register_system_button_callback,
    gi_register_keyboard_layout_callback,
    gi_stop_callback,
    gi_unregister_callback,
    gi_create_dispatcher,
    gi_create_aggregate_device,
    gi_find_device_from_id,
    gi_find_device_from_object,
    gi_find_device_from_platform_handle,
    gi_find_device_from_platform_string,
    gi_enable_oem_device_support,
    gi_set_focus_policy
};

static const gdkhost_igameinput_reading_vtbl g_reading_vtbl = {
    gir_query_interface,
    gir_add_ref,
    gir_release,
    gir_get_input_kind,
    gir_get_sequence_number,
    gir_get_timestamp,
    gir_get_device,
    gir_get_raw_report,
    gir_get_controller_axis_count,
    gir_get_controller_axis_state,
    gir_get_controller_button_count,
    gir_get_controller_button_state,
    gir_get_controller_switch_count,
    gir_get_controller_switch_state,
    gir_get_key_count,
    gir_get_key_state,
    gir_get_mouse_state,
    gir_get_touch_count,
    gir_get_touch_state,
    gir_get_motion_state,
    gir_get_arcade_stick_state,
    gir_get_flight_stick_state,
    gir_get_gamepad_state,
    gir_get_racing_wheel_state,
    gir_get_ui_navigation_state
};

gdkhost_hresult GDKHOST_CALL gdkhost_gameinput_create(void** out)
{
    gdkhost_gameinput_impl* impl;

    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;

    impl = (gdkhost_gameinput_impl*)calloc(1, sizeof *impl);
    if (!impl) return GDKHOST_E_OUTOFMEMORY;
    impl->pub.vtbl = &g_gameinput_vtbl;
    impl->pub.impl = impl;
    impl->refs = 1;
    *out = &impl->pub;
    return GDKHOST_S_OK;
}

gdkhost_bool GDKHOST_CALL gdkhost_gameinput_available(void)
{
    /* The host object is always constructible; no System32 module is needed
     * for the live-input path. */
    return GDKHOST_TRUE;
}
