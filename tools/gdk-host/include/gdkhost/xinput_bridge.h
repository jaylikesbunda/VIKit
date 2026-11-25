/* gdkhost/xinput_bridge.h -- XInput / GameInput host bridge.
 *
 * XInput is a public Windows API with a stable ABI; this bridge resolves it
 * from System32 and forwards.  GameInputCreate returns a host IGameInput
 * object whose vtable order and IIDs match the public GameInput.h.  Its
 * GetCurrentReading() and IGameInputReading::GetGamepadState() carry the live
 * XInput state or the keyboard fallback; every other GameInput method fails
 * closed.  Raw System32 GameInput forwarding remains available through
 * gdkhost_gameinput_create_system().
 */
#ifndef GDKHOST_XINPUT_BRIDGE_H
#define GDKHOST_XINPUT_BRIDGE_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

#define GDKHOST_XINPUT_MAX_USERS 4u
#define GDKHOST_XINPUT_DEVICE_NOT_CONNECTED 1167u /* ERROR_DEVICE_NOT_CONNECTED */
#define GDKHOST_XINPUT_BAD_ARGUMENTS        160u  /* ERROR_BAD_ARGUMENTS */

typedef struct gdkhost_xinput_gamepad {
    uint16_t buttons;
    uint8_t  left_trigger;
    uint8_t  right_trigger;
    int16_t  thumb_lx;
    int16_t  thumb_ly;
    int16_t  thumb_rx;
    int16_t  thumb_ry;
} gdkhost_xinput_gamepad;

typedef struct gdkhost_xinput_state {
    uint32_t packet_number;
    gdkhost_xinput_gamepad gamepad;
} gdkhost_xinput_state;

typedef struct gdkhost_xinput_vibration {
    uint16_t left_motor_speed;
    uint16_t right_motor_speed;
} gdkhost_xinput_vibration;

/* Return 0, GDKHOST_XINPUT_DEVICE_NOT_CONNECTED or
 * GDKHOST_XINPUT_BAD_ARGUMENTS.  NULL state / index >= 4 is bad arguments. */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_xinput_get_state(
    uint32_t user_index, gdkhost_xinput_state* state);
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_xinput_set_state(
    uint32_t user_index, const gdkhost_xinput_vibration* vibration);

/* 1 when xinput1_4.dll (or xinput1_3.dll) and the entry points resolve. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xinput_available(void);

/* GameInputCreate(IGameInput**) -> the host IGameInput object.  Always
 * succeeds for a writable out pointer; *out is NULL on failure.  The object's
 * GetCurrentReading/GetGamepadState carry the live poll below. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_gameinput_create(void** out);
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_gameinput_available(void);

/* Raw System32 GameInput.dll!GameInputCreate forwarder, kept as a diagnostic
 * escape hatch.  E_HOST_MISSING/E_PROC_MISSING when the module/export is
 * absent.  The import binding is gdkhost_gameinput_create(). */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_gameinput_create_system(
    void** out);
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_gameinput_system_available(void);

/* GameInput.dll!#1 -> the host IGameInput factory.
 *
 * The Psychonauts 2 testbed imports GameInput by ordinal, not by name.  On
 * this host GameInput.dll's ordinal 1 resolves to the same address as its
 * named GameInputCreate export (verified with the same pointer-equality check
 * the XAudio2 ordinal resolvers use); xvalkyrie registers "#1" to the same
 * factory.  The resolver returns gdkhost_gameinput_create() only when that
 * equality holds on the loaded System32 module, so a host whose ordinal table
 * differs leaves the import a named trap instead of guessing. */
GDKHOST_API void* GDKHOST_CALL gdkhost_gameinput_resolve_ordinal1(void);
/* Name ordinal 1 resolves to on this host ("" when it does not match). */
GDKHOST_API const char* GDKHOST_CALL gdkhost_gameinput_ordinal_name(
    unsigned ordinal);

/* ------------------------------------------------------------------ */
/* IGameInput / IGameInputReading (public GameInput.h ABI)            */
/* ------------------------------------------------------------------ */
/* The public GameInput.h vtable order and IIDs are fixed; the host object
 * uses them verbatim so a caller compiled against the real header can call
 * through the same slots.  Only the methods needed to carry live input are
 * implemented; every other method fails closed with E_NOTIMPL / false / 0
 * and never dereferences an argument. */

GDKHOST_API extern const gdkhost_guid gdkhost_iid_IGameInput;
GDKHOST_API extern const gdkhost_guid gdkhost_iid_IGameInputReading;

/* GameInputKind bits (public GameInput.h). */
#define GDKHOST_GAMEINPUT_KIND_UNKNOWN  0x00000000u
#define GDKHOST_GAMEINPUT_KIND_KEYBOARD 0x00000010u
#define GDKHOST_GAMEINPUT_KIND_GAMEPAD  0x00040000u

/* GameInputGamepadButtons bits (public GameInput.h). */
#define GDKHOST_GAMEINPUT_GAMEPAD_NONE             0x00000000u
#define GDKHOST_GAMEINPUT_GAMEPAD_MENU             0x00000001u
#define GDKHOST_GAMEINPUT_GAMEPAD_VIEW             0x00000002u
#define GDKHOST_GAMEINPUT_GAMEPAD_A                0x00000004u
#define GDKHOST_GAMEINPUT_GAMEPAD_B                0x00000008u
#define GDKHOST_GAMEINPUT_GAMEPAD_X                0x00000010u
#define GDKHOST_GAMEINPUT_GAMEPAD_Y                0x00000020u
#define GDKHOST_GAMEINPUT_GAMEPAD_DPAD_UP          0x00000040u
#define GDKHOST_GAMEINPUT_GAMEPAD_DPAD_DOWN        0x00000080u
#define GDKHOST_GAMEINPUT_GAMEPAD_DPAD_LEFT        0x00000100u
#define GDKHOST_GAMEINPUT_GAMEPAD_DPAD_RIGHT       0x00000200u
#define GDKHOST_GAMEINPUT_GAMEPAD_LEFT_SHOULDER    0x00000400u
#define GDKHOST_GAMEINPUT_GAMEPAD_RIGHT_SHOULDER   0x00000800u
#define GDKHOST_GAMEINPUT_GAMEPAD_LEFT_THUMBSTICK  0x00001000u
#define GDKHOST_GAMEINPUT_GAMEPAD_RIGHT_THUMBSTICK 0x00002000u

/* Layout-identical to public GameInputGamepadState (0x1C bytes on x64). */
typedef struct gdkhost_gameinput_gamepad_state {
    uint32_t buttons;             /* GDKHOST_GAMEINPUT_GAMEPAD_* */
    float    left_trigger;        /* 0..1 */
    float    right_trigger;       /* 0..1 */
    float    left_thumbstick_x;   /* -1..1 */
    float    left_thumbstick_y;
    float    right_thumbstick_x;
    float    right_thumbstick_y;
} gdkhost_gameinput_gamepad_state;

typedef struct gdkhost_igameinput gdkhost_igameinput;
typedef struct gdkhost_igameinput_reading gdkhost_igameinput_reading;

typedef struct gdkhost_igameinput_vtbl {
    gdkhost_hresult (GDKHOST_CALL* QueryInterface)(
        gdkhost_igameinput*, const gdkhost_guid*, void**);
    uint32_t (GDKHOST_CALL* AddRef)(gdkhost_igameinput*);
    uint32_t (GDKHOST_CALL* Release)(gdkhost_igameinput*);
    uint64_t (GDKHOST_CALL* GetCurrentTimestamp)(gdkhost_igameinput*);
    gdkhost_hresult (GDKHOST_CALL* GetCurrentReading)(
        gdkhost_igameinput*, uint32_t input_kind, void* device,
        gdkhost_igameinput_reading** reading);
    gdkhost_hresult (GDKHOST_CALL* GetNextReading)(
        gdkhost_igameinput*, gdkhost_igameinput_reading* reference_reading,
        uint32_t input_kind, void* device,
        gdkhost_igameinput_reading** reading);
    gdkhost_hresult (GDKHOST_CALL* GetPreviousReading)(
        gdkhost_igameinput*, gdkhost_igameinput_reading* reference_reading,
        uint32_t input_kind, void* device,
        gdkhost_igameinput_reading** reading);
    gdkhost_hresult (GDKHOST_CALL* GetTemporalReading)(
        gdkhost_igameinput*, uint64_t timestamp, void* device,
        gdkhost_igameinput_reading** reading);
    gdkhost_hresult (GDKHOST_CALL* RegisterReadingCallback)(
        gdkhost_igameinput*, void* device, uint32_t input_kind,
        float analog_threshold, void* context, void* callback,
        uint64_t* callback_token);
    gdkhost_hresult (GDKHOST_CALL* RegisterDeviceCallback)(
        gdkhost_igameinput*, void* device, uint32_t input_kind,
        uint32_t status_filter, uint32_t enumeration_kind, void* context,
        void* callback, uint64_t* callback_token);
    gdkhost_hresult (GDKHOST_CALL* RegisterSystemButtonCallback)(
        gdkhost_igameinput*, void* device, uint32_t button_filter,
        void* context, void* callback, uint64_t* callback_token);
    gdkhost_hresult (GDKHOST_CALL* RegisterKeyboardLayoutCallback)(
        gdkhost_igameinput*, void* device, void* context, void* callback,
        uint64_t* callback_token);
    void (GDKHOST_CALL* StopCallback)(gdkhost_igameinput*, uint64_t token);
    uint8_t (GDKHOST_CALL* UnregisterCallback)(
        gdkhost_igameinput*, uint64_t token, uint64_t timeout_microseconds);
    gdkhost_hresult (GDKHOST_CALL* CreateDispatcher)(
        gdkhost_igameinput*, void** dispatcher);
    gdkhost_hresult (GDKHOST_CALL* CreateAggregateDevice)(
        gdkhost_igameinput*, uint32_t input_kind, void** device);
    gdkhost_hresult (GDKHOST_CALL* FindDeviceFromId)(
        gdkhost_igameinput*, const void* value, void** device);
    gdkhost_hresult (GDKHOST_CALL* FindDeviceFromObject)(
        gdkhost_igameinput*, void* value, void** device);
    gdkhost_hresult (GDKHOST_CALL* FindDeviceFromPlatformHandle)(
        gdkhost_igameinput*, void* value, void** device);
    gdkhost_hresult (GDKHOST_CALL* FindDeviceFromPlatformString)(
        gdkhost_igameinput*, const wchar_t* value, void** device);
    void (GDKHOST_CALL* EnableOemDeviceSupport)(
        gdkhost_igameinput*, uint16_t vendor_id, uint16_t product_id,
        uint8_t interface_number, uint8_t collection_number);
    void (GDKHOST_CALL* SetFocusPolicy)(
        gdkhost_igameinput*, uint32_t policy);
} gdkhost_igameinput_vtbl;

struct gdkhost_igameinput {
    const gdkhost_igameinput_vtbl* vtbl;
    void* impl; /* host-owned state; never dereferenced by callers */
};

typedef struct gdkhost_igameinput_reading_vtbl {
    gdkhost_hresult (GDKHOST_CALL* QueryInterface)(
        gdkhost_igameinput_reading*, const gdkhost_guid*, void**);
    uint32_t (GDKHOST_CALL* AddRef)(gdkhost_igameinput_reading*);
    uint32_t (GDKHOST_CALL* Release)(gdkhost_igameinput_reading*);
    uint32_t (GDKHOST_CALL* GetInputKind)(gdkhost_igameinput_reading*);
    uint64_t (GDKHOST_CALL* GetSequenceNumber)(
        gdkhost_igameinput_reading*, uint32_t input_kind);
    uint64_t (GDKHOST_CALL* GetTimestamp)(gdkhost_igameinput_reading*);
    void (GDKHOST_CALL* GetDevice)(gdkhost_igameinput_reading*, void** device);
    uint8_t (GDKHOST_CALL* GetRawReport)(
        gdkhost_igameinput_reading*, void** report);
    uint32_t (GDKHOST_CALL* GetControllerAxisCount)(
        gdkhost_igameinput_reading*);
    uint32_t (GDKHOST_CALL* GetControllerAxisState)(
        gdkhost_igameinput_reading*, uint32_t count, float* state_array);
    uint32_t (GDKHOST_CALL* GetControllerButtonCount)(
        gdkhost_igameinput_reading*);
    uint32_t (GDKHOST_CALL* GetControllerButtonState)(
        gdkhost_igameinput_reading*, uint32_t count, uint8_t* state_array);
    uint32_t (GDKHOST_CALL* GetControllerSwitchCount)(
        gdkhost_igameinput_reading*);
    uint32_t (GDKHOST_CALL* GetControllerSwitchState)(
        gdkhost_igameinput_reading*, uint32_t count, int32_t* state_array);
    uint32_t (GDKHOST_CALL* GetKeyCount)(gdkhost_igameinput_reading*);
    uint32_t (GDKHOST_CALL* GetKeyState)(
        gdkhost_igameinput_reading*, uint32_t count, void* state_array);
    uint8_t (GDKHOST_CALL* GetMouseState)(
        gdkhost_igameinput_reading*, void* state);
    uint32_t (GDKHOST_CALL* GetTouchCount)(gdkhost_igameinput_reading*);
    uint32_t (GDKHOST_CALL* GetTouchState)(
        gdkhost_igameinput_reading*, uint32_t count, void* state_array);
    uint8_t (GDKHOST_CALL* GetMotionState)(
        gdkhost_igameinput_reading*, void* state);
    uint8_t (GDKHOST_CALL* GetArcadeStickState)(
        gdkhost_igameinput_reading*, void* state);
    uint8_t (GDKHOST_CALL* GetFlightStickState)(
        gdkhost_igameinput_reading*, void* state);
    uint8_t (GDKHOST_CALL* GetGamepadState)(
        gdkhost_igameinput_reading*, gdkhost_gameinput_gamepad_state* state);
    uint8_t (GDKHOST_CALL* GetRacingWheelState)(
        gdkhost_igameinput_reading*, void* state);
    uint8_t (GDKHOST_CALL* GetUiNavigationState)(
        gdkhost_igameinput_reading*, void* state);
} gdkhost_igameinput_reading_vtbl;

struct gdkhost_igameinput_reading {
    const gdkhost_igameinput_reading_vtbl* vtbl;
    void* impl; /* host-owned state; never dereferenced by callers */
};

/* ------------------------------------------------------------------ */
/* live gamepad input                                                 */
/* ------------------------------------------------------------------ */
/* XInput button bits (the public XINPUT_GAMEPAD_* values). */
#define GDKHOST_GAMEPAD_DPAD_UP        0x0001u
#define GDKHOST_GAMEPAD_DPAD_DOWN      0x0002u
#define GDKHOST_GAMEPAD_DPAD_LEFT      0x0004u
#define GDKHOST_GAMEPAD_DPAD_RIGHT     0x0008u
#define GDKHOST_GAMEPAD_START          0x0010u
#define GDKHOST_GAMEPAD_BACK           0x0020u
#define GDKHOST_GAMEPAD_LEFT_THUMB      0x0040u
#define GDKHOST_GAMEPAD_RIGHT_THUMB     0x0080u
#define GDKHOST_GAMEPAD_LEFT_SHOULDER   0x0100u
#define GDKHOST_GAMEPAD_RIGHT_SHOULDER  0x0200u
#define GDKHOST_GAMEPAD_A              0x1000u
#define GDKHOST_GAMEPAD_B              0x2000u
#define GDKHOST_GAMEPAD_X              0x4000u
#define GDKHOST_GAMEPAD_Y              0x8000u

/* Keyboard bits that can stand in for a gamepad when no controller is
 * attached.  WASD and the arrow keys both drive the D-pad / left stick;
 * Enter is A, Esc is B and Space is X. */
#define GDKHOST_INPUT_KEY_UP      0x0001u
#define GDKHOST_INPUT_KEY_DOWN    0x0002u
#define GDKHOST_INPUT_KEY_LEFT    0x0004u
#define GDKHOST_INPUT_KEY_RIGHT   0x0008u
#define GDKHOST_INPUT_KEY_ENTER   0x0010u
#define GDKHOST_INPUT_KEY_ESCAPE  0x0020u
#define GDKHOST_INPUT_KEY_SPACE   0x0040u
#define GDKHOST_INPUT_KEY_ALL     0x007Fu

#define GDKHOST_INPUT_SOURCE_NONE     0u
#define GDKHOST_INPUT_SOURCE_XINPUT   1u
#define GDKHOST_INPUT_SOURCE_KEYBOARD 2u

typedef struct gdkhost_gamepad_input {
    uint32_t struct_size;
    uint32_t version;              /* 1 */
    uint32_t source;               /* GDKHOST_INPUT_SOURCE_* */
    uint32_t user_index;           /* XInput slot that answered, or 0 */
    uint32_t connected;            /* 1 when a live device produced this */
    uint32_t packet_number;        /* changes when the state changes */
    uint32_t keyboard_keys;        /* GDKHOST_INPUT_KEY_* actually held */
    uint32_t reserved;
    gdkhost_xinput_gamepad pad;
} gdkhost_gamepad_input;

#define GDKHOST_GAMEPAD_INPUT_VERSION 1u

/* Poll for live input.
 *
 *   1. XInput slots 0..3 in order; the first slot that answers
 *      ERROR_SUCCESS produces the state (source = XINPUT).
 *   2. When no controller answers and the keyboard fallback is enabled, the
 *      keyboard is sampled with GetAsyncKeyState() and translated
 *      (source = KEYBOARD).
 *   3. Otherwise the result reports source = NONE / connected = 0 and a
 *      zeroed pad.  Nothing is invented.
 *
 * `out` is always fully written (and tagged) on success. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_input_poll(
    gdkhost_gamepad_input* out);

/* Keyboard fallback switch (default on).  Off means: no controller, no
 * state -- the caller sees source = NONE. */
GDKHOST_API void GDKHOST_CALL gdkhost_input_set_keyboard_fallback(
    gdkhost_bool on);
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_input_keyboard_fallback_enabled(
    void);

/* Sample the keyboard now (GDKHOST_INPUT_KEY_* mask).  Public so a test can
 * assert the translation without a physical keyboard. */
GDKHOST_API uint32_t GDKHOST_CALL gdkhost_input_read_keyboard(void);

/* Translate a key mask into a gamepad state.  Pure function, unit-testable. */
GDKHOST_API void GDKHOST_CALL gdkhost_input_translate_keys(
    uint32_t keys, gdkhost_xinput_gamepad* pad);

/* Test hook: force the keyboard mask instead of GetAsyncKeyState().
 * GDKHOST_INPUT_KEY_ALL selects "inject nothing" and returns to the live
 * keyboard.  A forced mask of 0 means "no keys held". */
GDKHOST_API void GDKHOST_CALL gdkhost_input_force_keyboard_for_test(
    gdkhost_bool force, uint32_t keys);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XINPUT_BRIDGE_H */
