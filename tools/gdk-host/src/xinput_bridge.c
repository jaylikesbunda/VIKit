/* xinput_bridge.c -- XInput forwarder and GameInput System32 probe.
 *
 * Both modules are loaded from %SystemRoot%\System32 only (internal.h's
 * gdkhost__load_system), so a file beside the host cannot hijack them.
 *
 * The GameInputCreate import binding lives in gameinput_host.c and returns a
 * host IGameInput; this file keeps the raw System32 forwarder as the
 * diagnostic gdkhost_gameinput_create_system().
 */
#include "internal.h"
#include "gdkhost/xinput_bridge.h"

typedef uint32_t (WINAPI* fn_xinput_get_state)(uint32_t, void*);
typedef uint32_t (WINAPI* fn_xinput_set_state)(uint32_t, const void*);
typedef long (WINAPI* fn_gameinput_create)(void**);

typedef struct xinput_state {
    void* module;
    fn_xinput_get_state get_state;
    fn_xinput_set_state set_state;
    int attempted;
} xinput_state;

static INIT_ONCE g_xinput_once = INIT_ONCE_STATIC_INIT;
static xinput_state g_xinput;

static BOOL CALLBACK xinput_init(PINIT_ONCE once, PVOID parameter,
                                 PVOID* context)
{
    (void)once;
    (void)parameter;
    (void)context;
    g_xinput.attempted = 1;
    g_xinput.module = gdkhost__load_system(L"xinput1_4.dll");
    if (!g_xinput.module) g_xinput.module = gdkhost__load_system(L"xinput1_3.dll");
    if (!g_xinput.module) {
        gdkhost_log(1, "XInput: xinput1_4.dll/xinput1_3.dll not found");
        return TRUE;
    }
    g_xinput.get_state =
        (fn_xinput_get_state)gdkhost__symbol(g_xinput.module, "XInputGetState");
    g_xinput.set_state =
        (fn_xinput_set_state)gdkhost__symbol(g_xinput.module, "XInputSetState");
    if (!g_xinput.get_state || !g_xinput.set_state) {
        gdkhost_log(1, "XInput: entry points missing; bridge disabled");
    }
    return TRUE;
}

static xinput_state* xinput_get(void)
{
    InitOnceExecuteOnce(&g_xinput_once, xinput_init, NULL, NULL);
    return &g_xinput;
}

gdkhost_bool GDKHOST_CALL gdkhost_xinput_available(void)
{
    xinput_state* state = xinput_get();
    return (state->get_state && state->set_state) ? GDKHOST_TRUE
                                                  : GDKHOST_FALSE;
}

uint32_t GDKHOST_CALL gdkhost_xinput_get_state(uint32_t user_index,
                                               gdkhost_xinput_state* out)
{
    xinput_state* state = xinput_get();
    if (!out || user_index >= GDKHOST_XINPUT_MAX_USERS) {
        return GDKHOST_XINPUT_BAD_ARGUMENTS;
    }
    memset(out, 0, sizeof *out);
    if (!state->get_state) return GDKHOST_XINPUT_DEVICE_NOT_CONNECTED;
    return state->get_state(user_index, out);
}

uint32_t GDKHOST_CALL gdkhost_xinput_set_state(
    uint32_t user_index, const gdkhost_xinput_vibration* vibration)
{
    xinput_state* state = xinput_get();
    if (!vibration || user_index >= GDKHOST_XINPUT_MAX_USERS) {
        return GDKHOST_XINPUT_BAD_ARGUMENTS;
    }
    if (!state->set_state) return GDKHOST_XINPUT_DEVICE_NOT_CONNECTED;
    return state->set_state(user_index, vibration);
}

/* ------------------------------------------------------------------ */
/* GameInput                                                          */
/* ------------------------------------------------------------------ */
typedef struct gameinput_state {
    void* module;
    fn_gameinput_create create;
} gameinput_state;

static INIT_ONCE g_gameinput_once = INIT_ONCE_STATIC_INIT;
static gameinput_state g_gameinput;

static BOOL CALLBACK gameinput_init(PINIT_ONCE once, PVOID parameter,
                                    PVOID* context)
{
    (void)once;
    (void)parameter;
    (void)context;
    g_gameinput.module = gdkhost__load_system(L"GameInput.dll");
    if (!g_gameinput.module) {
        gdkhost_log(2, "GameInput.dll not present; the System32 forwarder is "
                       "unavailable (the host IGameInput is unaffected)");
        return TRUE;
    }
    g_gameinput.create =
        (fn_gameinput_create)gdkhost__symbol(g_gameinput.module,
                                             "GameInputCreate");
    if (!g_gameinput.create) {
        gdkhost_log(1, "GameInput.dll has no GameInputCreate export");
    }
    return TRUE;
}

static gameinput_state* gameinput_get(void)
{
    InitOnceExecuteOnce(&g_gameinput_once, gameinput_init, NULL, NULL);
    return &g_gameinput;
}

gdkhost_bool GDKHOST_CALL gdkhost_gameinput_system_available(void)
{
    gameinput_state* state = gameinput_get();
    return state->create ? GDKHOST_TRUE : GDKHOST_FALSE;
}

gdkhost_hresult GDKHOST_CALL gdkhost_gameinput_create_system(void** out)
{
    gameinput_state* state = gameinput_get();
    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!state->module) return GDKHOST_E_HOST_MISSING;
    if (!state->create) return GDKHOST_E_PROC_MISSING;
    return (gdkhost_hresult)state->create(out);
}

void* GDKHOST_CALL gdkhost_gameinput_resolve_ordinal1(void)
{
    gameinput_state* state = gameinput_get();
    void* by_ordinal;
    void* by_name;

    if (!state->module) {
        gdkhost_log(2, "GameInput.dll!#1: no System32 GameInput.dll; the "
                       "ordinal import stays a named trap");
        return NULL;
    }
    by_ordinal = gdkhost__symbol_ordinal(state->module, 1u);
    by_name = gdkhost__symbol(state->module, "GameInputCreate");
    if (!by_ordinal || by_ordinal != by_name) {
        gdkhost_log(1, "GameInput.dll!#1 does not resolve to GameInputCreate "
                       "on this host; left unbound");
        return NULL;
    }
    return (void*)&gdkhost_gameinput_create;
}

const char* GDKHOST_CALL gdkhost_gameinput_ordinal_name(unsigned ordinal)
{
    gameinput_state* state = gameinput_get();
    if (ordinal != 1u || !state->module) return "";
    if (gdkhost__symbol_ordinal(state->module, 1u) !=
        gdkhost__symbol(state->module, "GameInputCreate")) {
        return "";
    }
    return "GameInputCreate";
}

/* ------------------------------------------------------------------ */
/* Native DualShock 4 & DualSense HID controller reader (USB + BT)    */
/* ------------------------------------------------------------------ */
/* Loads hid.dll and setupapi.dll dynamically from System32 so no extra
 * link libraries are needed.  Supports Sony DS4 (05C4, 09CC, 0BA0) and
 * DualSense / DualSense Edge (0CE6, 0DF2) plug-and-play over USB & BT. */
#include <setupapi.h>

typedef struct hid_attributes {
    ULONG Size;
    USHORT VendorID;
    USHORT ProductID;
    USHORT VersionNumber;
} hid_attributes;

typedef void (WINAPI* fn_hidd_get_guid)(GUID*);
typedef BOOLEAN (WINAPI* fn_hidd_get_attrs)(HANDLE, hid_attributes*);
typedef HDEVINFO (WINAPI* fn_sd_get_devs)(const GUID*, PCWSTR, HWND, DWORD);
typedef BOOL (WINAPI* fn_sd_enum_if)(HDEVINFO, PSP_DEVINFO_DATA, const GUID*, DWORD, PSP_DEVICE_INTERFACE_DATA);
typedef BOOL (WINAPI* fn_sd_get_detail)(HDEVINFO, PSP_DEVICE_INTERFACE_DATA, PSP_DEVICE_INTERFACE_DETAIL_DATA_W, DWORD, PDWORD, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI* fn_sd_destroy)(HDEVINFO);

static SRWLOCK g_hid_lock = SRWLOCK_INIT;
static gdkhost_xinput_gamepad g_hid_pad;
static uint32_t g_hid_connected;
static uint32_t g_hid_packet;
static INIT_ONCE g_hid_once = INIT_ONCE_STATIC_INIT;

static int16_t hid_axis_u8(uint8_t v, int invert)
{
    int32_t s = ((int32_t)v - 128) * 256;
    if (v >= 128) s += (v - 128);
    if (invert) s = -s - 1;
    if (s > 32767) s = 32767;
    if (s < -32768) s = -32768;
    return (int16_t)s;
}

static uint16_t hid_parse_hat(uint8_t hat)
{
    switch (hat & 0x0Fu) {
    case 0: return GDKHOST_GAMEPAD_DPAD_UP;
    case 1: return GDKHOST_GAMEPAD_DPAD_UP | GDKHOST_GAMEPAD_DPAD_RIGHT;
    case 2: return GDKHOST_GAMEPAD_DPAD_RIGHT;
    case 3: return GDKHOST_GAMEPAD_DPAD_DOWN | GDKHOST_GAMEPAD_DPAD_RIGHT;
    case 4: return GDKHOST_GAMEPAD_DPAD_DOWN;
    case 5: return GDKHOST_GAMEPAD_DPAD_DOWN | GDKHOST_GAMEPAD_DPAD_LEFT;
    case 6: return GDKHOST_GAMEPAD_DPAD_LEFT;
    case 7: return GDKHOST_GAMEPAD_DPAD_UP | GDKHOST_GAMEPAD_DPAD_LEFT;
    default: return 0u;
    }
}

static int hid_decode_sony(uint16_t pid, const uint8_t* r, DWORD n,
                           gdkhost_xinput_gamepad* pad)
{
    int is_ds5 = (pid == 0x0CE6u || pid == 0x0DF2u);
    uint8_t lx, ly, rx, ry, b5, b6, lt, rt;
    uint16_t btns = 0u;

    if (n < 10u) return 0;
    if (is_ds5) {
        if (r[0] == 0x01u && n >= 12u) {
            /* DualSense USB (64B) */
            lx = r[1]; ly = r[2]; rx = r[3]; ry = r[4];
            lt = r[5]; rt = r[6]; b5 = r[8]; b6 = r[9];
        } else if (r[0] == 0x31u && n >= 12u) {
            /* DualSense Bluetooth full report (78B) */
            lx = r[2]; ly = r[3]; rx = r[4]; ry = r[5];
            lt = r[6]; rt = r[7]; b5 = r[9]; b6 = r[10];
        } else if (r[0] == 0x01u) {
            /* DualSense Bluetooth basic report (10B) */
            lx = r[1]; ly = r[2]; rx = r[3]; ry = r[4];
            b5 = r[5]; b6 = r[6]; lt = r[8]; rt = r[9];
        } else {
            return 0;
        }
    } else {
        /* DualShock 4 USB (0x01) or Bluetooth (0x11) */
        DWORD base = (r[0] == 0x11u) ? 3u : (r[0] == 0x01u ? 1u : 0u);
        if (!base || n < base + 9u) return 0;
        lx = r[base + 0]; ly = r[base + 1]; rx = r[base + 2]; ry = r[base + 3];
        b5 = r[base + 4]; b6 = r[base + 5]; lt = r[base + 7]; rt = r[base + 8];
    }

    btns |= hid_parse_hat(b5);
    if (b5 & 0x10u) btns |= GDKHOST_GAMEPAD_X;              /* Square   -> X */
    if (b5 & 0x20u) btns |= GDKHOST_GAMEPAD_A;              /* Cross    -> A */
    if (b5 & 0x40u) btns |= GDKHOST_GAMEPAD_B;              /* Circle   -> B */
    if (b5 & 0x80u) btns |= GDKHOST_GAMEPAD_Y;              /* Triangle -> Y */
    if (b6 & 0x01u) btns |= GDKHOST_GAMEPAD_LEFT_SHOULDER;  /* L1       -> LB */
    if (b6 & 0x02u) btns |= GDKHOST_GAMEPAD_RIGHT_SHOULDER; /* R1       -> RB */
    if (b6 & 0x10u) btns |= GDKHOST_GAMEPAD_BACK;           /* Share    -> View */
    if (b6 & 0x20u) btns |= GDKHOST_GAMEPAD_START;          /* Options  -> Menu */
    if (b6 & 0x40u) btns |= GDKHOST_GAMEPAD_LEFT_THUMB;     /* L3       -> LS */
    if (b6 & 0x80u) btns |= GDKHOST_GAMEPAD_RIGHT_THUMB;    /* R3       -> RS */

    memset(pad, 0, sizeof *pad);
    pad->buttons = btns;
    pad->left_trigger = lt;
    pad->right_trigger = rt;
    pad->thumb_lx = hid_axis_u8(lx, 0);
    pad->thumb_ly = hid_axis_u8(ly, 1);
    pad->thumb_rx = hid_axis_u8(rx, 0);
    pad->thumb_ry = hid_axis_u8(ry, 1);
    return 1;
}

static HANDLE hid_open_sony(uint16_t* out_pid)
{
    void* hid_mod = gdkhost__load_system(L"hid.dll");
    void* sa_mod = gdkhost__load_system(L"setupapi.dll");
    fn_hidd_get_guid get_guid;
    fn_hidd_get_attrs get_attrs;
    fn_sd_get_devs get_devs;
    fn_sd_enum_if enum_if;
    fn_sd_get_detail get_detail;
    fn_sd_destroy destroy_devs;
    GUID hid_guid;
    HDEVINFO devs;
    DWORD idx;

    if (!hid_mod || !sa_mod) return INVALID_HANDLE_VALUE;
    get_guid = (fn_hidd_get_guid)gdkhost__symbol(hid_mod, "HidD_GetHidGuid");
    get_attrs = (fn_hidd_get_attrs)gdkhost__symbol(hid_mod, "HidD_GetAttributes");
    get_devs = (fn_sd_get_devs)gdkhost__symbol(sa_mod, "SetupDiGetClassDevsW");
    enum_if = (fn_sd_enum_if)gdkhost__symbol(sa_mod, "SetupDiEnumDeviceInterfaces");
    get_detail = (fn_sd_get_detail)gdkhost__symbol(sa_mod, "SetupDiGetDeviceInterfaceDetailW");
    destroy_devs = (fn_sd_destroy)gdkhost__symbol(sa_mod, "SetupDiDestroyDeviceInfoList");
    if (!get_guid || !get_attrs || !get_devs || !enum_if || !get_detail || !destroy_devs)
        return INVALID_HANDLE_VALUE;

    get_guid(&hid_guid);
    devs = get_devs(&hid_guid, NULL, NULL, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
    if (devs == INVALID_HANDLE_VALUE) return INVALID_HANDLE_VALUE;

    for (idx = 0; idx < 256u; ++idx) {
        SP_DEVICE_INTERFACE_DATA ifd;
        DWORD req = 0;
        unsigned char buf[1024];
        PSP_DEVICE_INTERFACE_DETAIL_DATA_W det;
        HANDLE h;
        hid_attributes attrs;

        memset(&ifd, 0, sizeof ifd);
        ifd.cbSize = sizeof ifd;
        if (!enum_if(devs, NULL, &hid_guid, idx, &ifd)) break;
        get_detail(devs, &ifd, NULL, 0, &req, NULL);
        if (req == 0u || req > sizeof buf) continue;
        det = (PSP_DEVICE_INTERFACE_DETAIL_DATA_W)buf;
        det->cbSize = sizeof(SP_DEVICE_INTERFACE_DETAIL_DATA_W);
        if (!get_detail(devs, &ifd, det, req, NULL, NULL)) continue;
        h = CreateFileW(det->DevicePath, GENERIC_READ | GENERIC_WRITE,
                        FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL, NULL);
        if (h == INVALID_HANDLE_VALUE) {
            h = CreateFileW(det->DevicePath, GENERIC_READ,
                            FILE_SHARE_READ | FILE_SHARE_WRITE, NULL, OPEN_EXISTING,
                            FILE_ATTRIBUTE_NORMAL, NULL);
        }
        if (h == INVALID_HANDLE_VALUE) continue;
        memset(&attrs, 0, sizeof attrs);
        attrs.Size = sizeof attrs;
        if (get_attrs(h, &attrs) && attrs.VendorID == 0x054Cu &&
            (attrs.ProductID == 0x05C4u || attrs.ProductID == 0x09CCu ||
             attrs.ProductID == 0x0BA0u || attrs.ProductID == 0x0CE6u ||
             attrs.ProductID == 0x0DF2u)) {
            if (out_pid) *out_pid = attrs.ProductID;
            destroy_devs(devs);
            return h;
        }
        CloseHandle(h);
    }
    destroy_devs(devs);
    return INVALID_HANDLE_VALUE;
}

static DWORD WINAPI hid_reader_thread(LPVOID param)
{
    (void)param;
    for (;;) {
        uint16_t pid = 0;
        HANDLE h = hid_open_sony(&pid);
        if (h == INVALID_HANDLE_VALUE) {
            AcquireSRWLockExclusive(&g_hid_lock);
            g_hid_connected = 0u;
            ReleaseSRWLockExclusive(&g_hid_lock);
            Sleep(1000);
            continue;
        }
        {
            char line[96];
            snprintf(line, sizeof line, "HID gamepad connected: Sony VID=054C PID=%04X", pid);
            gdkhost_log(2, line);
        }
        AcquireSRWLockExclusive(&g_hid_lock);
        g_hid_connected = 1u;
        ReleaseSRWLockExclusive(&g_hid_lock);
        for (;;) {
            uint8_t report[128];
            DWORD got = 0;
            gdkhost_xinput_gamepad pad;
            if (!ReadFile(h, report, sizeof report, &got, NULL) || got == 0u) break;
            if (hid_decode_sony(pid, report, got, &pad)) {
                AcquireSRWLockExclusive(&g_hid_lock);
                if (memcmp(&g_hid_pad, &pad, sizeof pad) != 0) {
                    g_hid_pad = pad;
                    g_hid_packet++;
                }
                g_hid_connected = 1u;
                ReleaseSRWLockExclusive(&g_hid_lock);
            }
        }
        CloseHandle(h);
        AcquireSRWLockExclusive(&g_hid_lock);
        g_hid_connected = 0u;
        memset(&g_hid_pad, 0, sizeof g_hid_pad);
        ReleaseSRWLockExclusive(&g_hid_lock);
        Sleep(500);
    }
    return 0;
}

static BOOL CALLBACK hid_start_once(PINIT_ONCE once, PVOID p, PVOID* ctx)
{
    HANDLE t;
    (void)once; (void)p; (void)ctx;
    t = CreateThread(NULL, 0, hid_reader_thread, NULL, 0, NULL);
    if (t) CloseHandle(t);
    return TRUE;
}

/* ------------------------------------------------------------------ */
/* live input: XInput, DualShock/DualSense HID, keyboard fallback     */
/* ------------------------------------------------------------------ */
static SRWLOCK g_input_lock = SRWLOCK_INIT;
static int g_keyboard_fallback = 1;
static int g_keyboard_forced;
static uint32_t g_keyboard_forced_mask;

void GDKHOST_CALL gdkhost_input_set_keyboard_fallback(gdkhost_bool on)
{
    AcquireSRWLockExclusive(&g_input_lock);
    g_keyboard_fallback = on ? 1 : 0;
    ReleaseSRWLockExclusive(&g_input_lock);
}

gdkhost_bool GDKHOST_CALL gdkhost_input_keyboard_fallback_enabled(void)
{
    int on;
    AcquireSRWLockShared(&g_input_lock);
    on = g_keyboard_fallback;
    ReleaseSRWLockShared(&g_input_lock);
    return on ? GDKHOST_TRUE : GDKHOST_FALSE;
}

void GDKHOST_CALL gdkhost_input_force_keyboard_for_test(gdkhost_bool force,
                                                        uint32_t keys)
{
    AcquireSRWLockExclusive(&g_input_lock);
    g_keyboard_forced = force ? 1 : 0;
    g_keyboard_forced_mask = keys & GDKHOST_INPUT_KEY_ALL;
    ReleaseSRWLockExclusive(&g_input_lock);
}

uint32_t GDKHOST_CALL gdkhost_input_read_keyboard(void)
{
    static const struct {
        uint32_t key;
        int vk;
    } map[] = {
        { GDKHOST_INPUT_KEY_UP,     VK_UP },
        { GDKHOST_INPUT_KEY_DOWN,   VK_DOWN },
        { GDKHOST_INPUT_KEY_LEFT,   VK_LEFT },
        { GDKHOST_INPUT_KEY_RIGHT,  VK_RIGHT },
        { GDKHOST_INPUT_KEY_ENTER,  VK_RETURN },
        { GDKHOST_INPUT_KEY_ESCAPE, VK_ESCAPE },
        { GDKHOST_INPUT_KEY_SPACE,  VK_SPACE },
        /* WASD mirrors the arrow keys. */
        { GDKHOST_INPUT_KEY_UP,     'W' },
        { GDKHOST_INPUT_KEY_DOWN,   'S' },
        { GDKHOST_INPUT_KEY_LEFT,   'A' },
        { GDKHOST_INPUT_KEY_RIGHT,  'D' },
    };
    uint32_t keys = 0;
    size_t i;
    int forced;
    {
        /* Unattended runs: GDKHOST_AUTOPRESS=<start_ms>:<period_ms> holds
         * Enter (-> A) for 250 ms every period from start_ms after the
         * first input poll. */
        static int ap_init = 0;
        static ULONGLONG ap_t0 = 0, ap_start = 0, ap_period = 0;
        if (!ap_init) {
            const char* e = getenv("GDKHOST_AUTOPRESS");
            ap_init = 1;
            ap_t0 = GetTickCount64();
            if (e && *e) {
                char* colon = NULL;
                ap_start = _strtoui64(e, &colon, 10);
                ap_period = (colon && *colon == ':') ? _strtoui64(colon + 1, NULL, 10) : 5000ull;
                if (!ap_period) ap_period = 5000ull;
            }
        }
        if (ap_period) {
            ULONGLONG t = GetTickCount64() - ap_t0;
            if (t >= ap_start && ((t - ap_start) % ap_period) < 250ull)
                return GDKHOST_INPUT_KEY_ENTER;
        }
    }

    AcquireSRWLockShared(&g_input_lock);
    forced = g_keyboard_forced;
    keys = g_keyboard_forced_mask;
    ReleaseSRWLockShared(&g_input_lock);
    if (forced) return keys;

    keys = 0;
    for (i = 0; i < GDKHOST_COUNTOF(map); ++i) {
        /* GetAsyncKeyState is the live, non-destructive keyboard read; the
         * high bit means "currently down".  Only the keys this bridge maps
         * are sampled, so nothing else in the process is observed. */
        if ((GetAsyncKeyState(map[i].vk) & 0x8000) != 0) {
            keys |= map[i].key;
        }
    }
    return keys;
}

void GDKHOST_CALL gdkhost_input_translate_keys(uint32_t keys,
                                               gdkhost_xinput_gamepad* pad)
{
    if (!pad) return;
    memset(pad, 0, sizeof *pad);
    if (keys & GDKHOST_INPUT_KEY_UP) {
        pad->buttons |= GDKHOST_GAMEPAD_DPAD_UP;
        pad->thumb_ly = 32767;
    }
    if (keys & GDKHOST_INPUT_KEY_DOWN) {
        pad->buttons |= GDKHOST_GAMEPAD_DPAD_DOWN;
        pad->thumb_ly = -32768;
    }
    if (keys & GDKHOST_INPUT_KEY_LEFT) {
        pad->buttons |= GDKHOST_GAMEPAD_DPAD_LEFT;
        pad->thumb_lx = -32768;
    }
    if (keys & GDKHOST_INPUT_KEY_RIGHT) {
        pad->buttons |= GDKHOST_GAMEPAD_DPAD_RIGHT;
        pad->thumb_lx = 32767;
    }
    if (keys & GDKHOST_INPUT_KEY_ENTER) pad->buttons |= GDKHOST_GAMEPAD_A;
    if (keys & GDKHOST_INPUT_KEY_ESCAPE) pad->buttons |= GDKHOST_GAMEPAD_B;
    if (keys & GDKHOST_INPUT_KEY_SPACE) pad->buttons |= GDKHOST_GAMEPAD_X;
}

gdkhost_hresult GDKHOST_CALL gdkhost_input_poll(gdkhost_gamepad_input* out)
{
    xinput_state* state;
    uint32_t slot;
    int fallback;

    if (!out) return GDKHOST_E_POINTER;
    if (out->struct_size != 0 &&
        out->struct_size < (uint32_t)sizeof *out) {
        return GDKHOST_E_INVALIDARG;
    }
    if (out->version != 0 && out->version > GDKHOST_GAMEPAD_INPUT_VERSION) {
        return GDKHOST_E_INVALIDARG;
    }

    memset(out, 0, sizeof *out);
    out->struct_size = (uint32_t)sizeof *out;
    out->version = GDKHOST_GAMEPAD_INPUT_VERSION;
    out->source = GDKHOST_INPUT_SOURCE_NONE;

    /* 1. A live XInput controller wins. */
    state = xinput_get();
    if (state->get_state) {
        for (slot = 0; slot < GDKHOST_XINPUT_MAX_USERS; ++slot) {
            gdkhost_xinput_state live;
            uint32_t result;
            memset(&live, 0, sizeof live);
            result = state->get_state(slot, &live);
            if (result == 0u) {
                out->source = GDKHOST_INPUT_SOURCE_XINPUT;
                out->user_index = slot;
                out->connected = 1u;
                out->packet_number = live.packet_number;
                out->pad = live.gamepad;
                return GDKHOST_S_OK;
            }
        }
    }

    /* 2. Native DualShock 4 / DualSense HID controller (USB & Bluetooth). */
    InitOnceExecuteOnce(&g_hid_once, hid_start_once, NULL, NULL);
    {
        uint32_t conn = 0u, pkt = 0u;
        gdkhost_xinput_gamepad hpad;
        AcquireSRWLockShared(&g_hid_lock);
        conn = g_hid_connected;
        pkt = g_hid_packet;
        hpad = g_hid_pad;
        ReleaseSRWLockShared(&g_hid_lock);
        if (conn) {
            out->source = GDKHOST_INPUT_SOURCE_XINPUT;
            out->user_index = 0u;
            out->connected = 1u;
            out->packet_number = pkt;
            out->pad = hpad;
            return GDKHOST_S_OK;
        }
    }

    /* 3. Keyboard fallback. */
    AcquireSRWLockShared(&g_input_lock);
    fallback = g_keyboard_fallback;
    ReleaseSRWLockShared(&g_input_lock);
    if (fallback) {
        uint32_t keys = gdkhost_input_read_keyboard() & GDKHOST_INPUT_KEY_ALL;
        out->keyboard_keys = keys;
        if (keys != 0u) {
            out->source = GDKHOST_INPUT_SOURCE_KEYBOARD;
            out->connected = 1u;
            gdkhost_input_translate_keys(keys, &out->pad);
            /* A synthetic packet number so a caller that watches it sees a
             * change when the key set changes. */
            out->packet_number = keys;
            return GDKHOST_S_OK;
        }
    }

    /* 3. No device, no keys: report nothing rather than inventing a state. */
    return GDKHOST_S_OK;
}
