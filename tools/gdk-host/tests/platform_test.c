/* platform_test.c -- topology/affinity, QPC/RDTSC, XInput/GameInput and the
 * explicit offline policy.  No controller, Store or Live service is used. */
#include "gdkhost/gdkhost.h"

#include <windows.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

static LONG g_checks = 0;
static LONG g_failures = 0;
static LONG g_offline_logs = 0;

static void GDKHOST_CALL capture_log(int level, const char* message)
{
    (void)level;
    if (!message) return;
    if (strstr(message, "offline policy") != NULL ||
        strstr(message, "XStoreCreateContext") != NULL ||
        strstr(message, "XUserAddAsync") != NULL) {
        InterlockedIncrement(&g_offline_logs);
    }
}

static void check(int condition, const char* what)
{
    InterlockedIncrement(&g_checks);
    if (!condition) {
        InterlockedIncrement(&g_failures);
        printf("FAIL  %s\n", what);
    } else {
        printf("ok    %s\n", what);
    }
}

static void check_hr(gdkhost_hresult hr, gdkhost_hresult expected,
                     const char* what)
{
    if (hr != expected) {
        printf("FAIL  %s (hr=0x%08lX expected 0x%08lX)\n", what,
               (unsigned long)(uint32_t)hr,
               (unsigned long)(uint32_t)expected);
        InterlockedIncrement(&g_checks);
        InterlockedIncrement(&g_failures);
    } else {
        check(1, what);
    }
}

static uint32_t popcount64(uint64_t value)
{
    uint32_t count = 0;
    while (value) {
        count += (uint32_t)(value & 1u);
        value >>= 1;
    }
    return count;
}

static double now_ms(void);

static void test_topology(void)
{
    gdkhost_cpu_topology topology;
    uint64_t clamped;

    printf("\n[topology: 7 cores / 14 threads]\n");
    check_hr(gdkhost_get_xbox_topology(NULL), GDKHOST_E_POINTER,
             "topology NULL is E_POINTER");
    memset(&topology, 0, sizeof topology);
    topology.struct_size = 4u;
    check_hr(gdkhost_get_xbox_topology(&topology), GDKHOST_E_INVALIDARG,
             "topology short struct is E_INVALIDARG");
    memset(&topology, 0, sizeof topology);
    topology.struct_size = (uint32_t)sizeof topology;
    topology.version = 99u;
    check_hr(gdkhost_get_xbox_topology(&topology), GDKHOST_E_INVALIDARG,
             "topology unknown version is E_INVALIDARG");

    memset(&topology, 0, sizeof topology);
    topology.struct_size = (uint32_t)sizeof topology;
    check_hr(gdkhost_get_xbox_topology(&topology), GDKHOST_S_OK,
             "topology query");
    check(topology.source_cores >= 1u && topology.source_threads >= 1u,
          "host topology is non-zero");
    check(topology.xbox_cores <= GDKHOST_XBOX_SERIES_CORES,
          "xbox cores are clamped to 7");
    check(topology.xbox_threads <= GDKHOST_XBOX_SERIES_THREADS,
          "xbox threads are clamped to 14");
    check(topology.xbox_mask != 0u, "xbox affinity mask is non-zero");
    check(popcount64(topology.xbox_mask) <= GDKHOST_XBOX_SERIES_THREADS,
          "xbox affinity mask has at most 14 bits");
    check(topology.clamped ==
              ((topology.source_cores > GDKHOST_XBOX_SERIES_CORES ||
                topology.source_threads > GDKHOST_XBOX_SERIES_THREADS)
                   ? 1u : 0u),
          "clamped flag matches the host topology");

    check(gdkhost_clamp_xbox_affinity(0u) == topology.xbox_mask,
          "clamp(0) returns the full xbox mask");
    clamped = gdkhost_clamp_xbox_affinity(~(uint64_t)0);
    check(clamped == topology.xbox_mask,
          "clamp(all) returns the xbox mask");
    check(gdkhost_clamp_xbox_affinity((uint64_t)1u << 40) != 0u,
          "clamp of a bit outside the mask still returns a usable mask");

    {
        gdkhost_hresult hr = gdkhost_apply_xbox_affinity(NULL);
        check_hr(hr, GDKHOST_S_OK, "apply affinity to the current thread");
        if (hr == GDKHOST_S_OK) {
            GROUP_AFFINITY affinity;
            memset(&affinity, 0, sizeof affinity);
            if (GetThreadGroupAffinity(GetCurrentThread(), &affinity)) {
                check(affinity.Group == 0u, "affinity is group 0");
                check(((uint64_t)affinity.Mask & ~topology.xbox_mask) == 0u,
                      "applied affinity is inside the xbox mask");
            } else {
                check(1, "thread group affinity query unavailable");
            }
        }
    }
}

static void test_timing(void)
{
    gdkhost_timing_info info;

    printf("\n[timing: QPC / RDTSC audit]\n");
    check_hr(gdkhost_timing_query(NULL), GDKHOST_E_POINTER,
             "timing NULL is E_POINTER");
    memset(&info, 0, sizeof info);
    info.struct_size = 4u;
    check_hr(gdkhost_timing_query(&info), GDKHOST_E_INVALIDARG,
             "timing short struct is E_INVALIDARG");
    memset(&info, 0, sizeof info);
    info.struct_size = (uint32_t)sizeof info;
    check_hr(gdkhost_timing_query(&info), GDKHOST_S_OK, "timing query");
    check(info.qpc_frequency > 0u, "QPC frequency is non-zero");
    check(info.qpc_stable == 1u, "QPC is stable across two reads");
    check(info.qpc_end >= info.qpc_start, "QPC does not go backwards");
    if (info.rdtsc_supported) {
        check(info.invariant_tsc == 1u, "RDTSC is only enabled when invariant");
        check(info.tsc_per_second_estimate > 0u,
              "RDTSC estimate is non-zero when supported");
        check(gdkhost_rdtsc_ticks() != 0u, "RDTSC ticks are non-zero");
    } else {
        check(info.tsc_per_second_estimate == 0u,
              "unsupported RDTSC is not estimated");
        check(gdkhost_rdtsc_ticks() == 0u,
              "unsupported RDTSC returns zero, not a fabricated value");
    }
    check(gdkhost_rdtsc_supported() == (info.rdtsc_supported ? 1 : 0),
          "RDTSC support query matches the timing record");
}

static void test_input(void)
{
    gdkhost_xinput_state state;
    gdkhost_xinput_vibration vibration;
    uint32_t result;
    int index;

    printf("\n[input: XInput / GameInput bridge]\n");
    check(gdkhost_xinput_available() == GDKHOST_TRUE ||
              gdkhost_xinput_available() == GDKHOST_FALSE,
          "XInput availability is a boolean");
    for (index = 0; index < (int)GDKHOST_XINPUT_MAX_USERS; ++index) {
        memset(&state, 0xCD, sizeof state);
        result = gdkhost_xinput_get_state((uint32_t)index, &state);
        check(result == 0u ||
                  result == GDKHOST_XINPUT_DEVICE_NOT_CONNECTED,
              "XInputGetState returns success or not-connected");
    }
    check(gdkhost_xinput_get_state(GDKHOST_XINPUT_MAX_USERS, &state) ==
              GDKHOST_XINPUT_BAD_ARGUMENTS,
          "out-of-range XInput user is bad arguments");
    check(gdkhost_xinput_get_state(0, NULL) == GDKHOST_XINPUT_BAD_ARGUMENTS,
          "NULL XInput state is bad arguments");
    memset(&vibration, 0, sizeof vibration);
    result = gdkhost_xinput_set_state(0, &vibration);
    check(result == 0u || result == GDKHOST_XINPUT_DEVICE_NOT_CONNECTED,
          "XInputSetState returns success or not-connected");
    check(gdkhost_xinput_set_state(GDKHOST_XINPUT_MAX_USERS, &vibration) ==
              GDKHOST_XINPUT_BAD_ARGUMENTS,
          "out-of-range XInput set is bad arguments");

    check(gdkhost_gameinput_available() == GDKHOST_TRUE,
          "the host GameInput object is always available");
    check_hr(gdkhost_gameinput_create(NULL), GDKHOST_E_POINTER,
             "GameInputCreate(NULL) is E_POINTER");
    /* GameInput.dll!#1: the resolver must verify ordinal 1 == named
     * GameInputCreate before handing out the host factory. */
    if (gdkhost_gameinput_system_available() == GDKHOST_TRUE) {
        void* ordinal1 = gdkhost_gameinput_resolve_ordinal1();
        check(ordinal1 == (void*)&gdkhost_gameinput_create,
              "GameInput.dll!#1 resolves to the host GameInputCreate factory");
        check(strcmp(gdkhost_gameinput_ordinal_name(1u), "GameInputCreate") == 0,
              "GameInput ordinal 1 is named GameInputCreate");
        check(gdkhost_gameinput_ordinal_name(2u)[0] == '\0',
              "an unverified GameInput ordinal has no name");
    } else {
        printf("ok    GameInput.dll absent: the ordinal resolver reports no match\n");
        check(gdkhost_gameinput_resolve_ordinal1() == NULL,
              "GameInput.dll!#1 stays unbound without the module");
    }
    {
        gdkhost_igameinput* gameinput = NULL;
        gdkhost_igameinput* same = NULL;
        gdkhost_igameinput_reading* reading = NULL;
        gdkhost_gameinput_gamepad_state pad_state;
        uint32_t kind;

        check_hr(gdkhost_gameinput_create((void**)&gameinput), GDKHOST_S_OK,
                 "GameInputCreate returns the host IGameInput");
        check(gameinput != NULL, "the host IGameInput is non-NULL");
        if (!gameinput) return;

        check(gameinput->vtbl != NULL, "the host IGameInput has a vtable");
        check_hr(gameinput->vtbl->QueryInterface(
                     gameinput, &gdkhost_iid_IGameInput, (void**)&same),
                 GDKHOST_S_OK, "IGameInput QueryInterface(IGameInput) succeeds");
        check(same == gameinput,
              "IGameInput QueryInterface returns the same object");
        if (same) (void)same->vtbl->Release(same);
        {
            gdkhost_guid bogus = { 0xdeadbeefu, 0u, 0u, { 0u } };
            void* nope = (void*)1;
            check_hr(gameinput->vtbl->QueryInterface(gameinput, &bogus, &nope),
                     GDKHOST_E_NOINTERFACE,
                     "IGameInput QueryInterface(unknown IID) is E_NOINTERFACE");
            check(nope == NULL,
                  "a failed IGameInput QueryInterface clears the out pointer");
        }
        check(gameinput->vtbl->GetCurrentTimestamp(gameinput) != 0u,
              "IGameInput GetCurrentTimestamp is microseconds");

        check_hr(gameinput->vtbl->GetCurrentReading(
                     gameinput, GDKHOST_GAMEINPUT_KIND_GAMEPAD, NULL, NULL),
                 GDKHOST_E_POINTER,
                 "GetCurrentReading(NULL reading) is E_POINTER");
        check_hr(gameinput->vtbl->GetCurrentReading(
                     gameinput, GDKHOST_GAMEINPUT_KIND_GAMEPAD, NULL, &reading),
                 GDKHOST_S_OK, "GetCurrentReading succeeds");
        check(reading != NULL, "GetCurrentReading returns a reading");
        if (reading) {
            gdkhost_igameinput_reading* same_reading = NULL;
            check_hr(reading->vtbl->QueryInterface(
                         reading, &gdkhost_iid_IGameInputReading,
                         (void**)&same_reading),
                     GDKHOST_S_OK,
                     "IGameInputReading QueryInterface succeeds");
            check(same_reading == reading,
                  "IGameInputReading QueryInterface returns the same object");
            if (same_reading) (void)same_reading->vtbl->Release(same_reading);
            check(reading->vtbl->GetTimestamp(reading) != 0u,
                  "the reading carries a timestamp");
            check(reading->vtbl->GetGamepadState(reading, NULL) == 0u,
                  "GetGamepadState(NULL) is false");
            kind = reading->vtbl->GetInputKind(reading);
            memset(&pad_state, 0, sizeof pad_state);
            if (kind == 0u) {
                check(reading->vtbl->GetGamepadState(reading, &pad_state) == 0u,
                      "a kind-0 reading has no gamepad state");
            } else {
                check(reading->vtbl->GetGamepadState(reading, &pad_state) != 0u,
                      "a reading with a kind reports a gamepad state");
            }
            (void)reading->vtbl->Release(reading);
            reading = NULL;
        }

        /* The live path must carry the forced keyboard fallback, unless a
         * real controller wins the poll. */
        gdkhost_input_force_keyboard_for_test(
            GDKHOST_TRUE, GDKHOST_INPUT_KEY_ENTER | GDKHOST_INPUT_KEY_LEFT);
        {
            gdkhost_gamepad_input probe;
            memset(&probe, 0, sizeof probe);
            probe.struct_size = (uint32_t)sizeof probe;
            (void)gdkhost_input_poll(&probe);
            check_hr(gameinput->vtbl->GetCurrentReading(
                         gameinput, GDKHOST_GAMEINPUT_KIND_GAMEPAD, NULL,
                         &reading),
                     GDKHOST_S_OK,
                     "a forced keyboard poll produces a reading");
            if (reading) {
                memset(&pad_state, 0, sizeof pad_state);
                kind = reading->vtbl->GetInputKind(reading);
                if (probe.source == GDKHOST_INPUT_SOURCE_KEYBOARD) {
                    check((kind & GDKHOST_GAMEINPUT_KIND_GAMEPAD) != 0u &&
                              (kind & GDKHOST_GAMEINPUT_KIND_KEYBOARD) != 0u,
                          "a keyboard reading reports Keyboard|Gamepad");
                    check(reading->vtbl->GetGamepadState(reading, &pad_state) !=
                              0u,
                          "the forced keys reach GetGamepadState");
                    check((pad_state.buttons & GDKHOST_GAMEINPUT_GAMEPAD_A) != 0u,
                          "Enter reaches GameInputGamepadA");
                    check((pad_state.buttons &
                           GDKHOST_GAMEINPUT_GAMEPAD_DPAD_LEFT) != 0u,
                          "Left reaches the GameInput D-pad");
                    check(pad_state.left_thumbstick_x < 0.0f,
                          "Left drives the GameInput left stick");
                } else if (probe.source == GDKHOST_INPUT_SOURCE_XINPUT) {
                    check(reading->vtbl->GetGamepadState(reading, &pad_state) !=
                              0u,
                          "a live controller reaches GetGamepadState");
                    check((kind & GDKHOST_GAMEINPUT_KIND_GAMEPAD) != 0u,
                          "a live controller reports the Gamepad kind");
                } else {
                    check(kind == 0u,
                          "no controller and no keys reports no kind");
                    check(reading->vtbl->GetGamepadState(reading, &pad_state) ==
                              0u,
                          "no controller and no keys reports no gamepad");
                }
                (void)reading->vtbl->Release(reading);
                reading = NULL;
            }
        }

        /* Fallback off and no keys: the reading must be empty. */
        gdkhost_input_set_keyboard_fallback(GDKHOST_FALSE);
        gdkhost_input_force_keyboard_for_test(GDKHOST_FALSE, 0u);
        check_hr(gameinput->vtbl->GetCurrentReading(
                     gameinput, GDKHOST_GAMEINPUT_KIND_GAMEPAD, NULL, &reading),
                 GDKHOST_S_OK, "an empty poll still returns a reading");
        if (reading) {
            memset(&pad_state, 0, sizeof pad_state);
            kind = reading->vtbl->GetInputKind(reading);
            if (kind == 0u) {
                check(reading->vtbl->GetGamepadState(reading, &pad_state) == 0u,
                      "fallback off and no controller reports no gamepad");
            } else {
                check(reading->vtbl->GetGamepadState(reading, &pad_state) != 0u,
                      "a live controller still reports a gamepad");
            }
            (void)reading->vtbl->Release(reading);
            reading = NULL;
        }
        gdkhost_input_set_keyboard_fallback(GDKHOST_TRUE);

        /* Unimplemented methods fail closed without writing through a
         * caller pointer. */
        {
            void* dispatcher = (void*)1;
            check_hr(gameinput->vtbl->CreateDispatcher(gameinput, &dispatcher),
                     GDKHOST_E_NOTIMPL, "CreateDispatcher fails closed");
            check(dispatcher == (void*)1,
                  "CreateDispatcher does not write on failure");
            check(gameinput->vtbl->UnregisterCallback(gameinput, 0u, 0u) == 0u,
                  "UnregisterCallback fails closed");
        }
        check(gameinput->vtbl->Release(gameinput) == 0u,
              "the IGameInput is released");
    }

    /* The raw System32 forwarder is still a fail-closed diagnostic. */
    {
        void* system_gameinput = NULL;
        gdkhost_hresult hr =
            gdkhost_gameinput_create_system(&system_gameinput);
        check(hr == GDKHOST_S_OK || hr == GDKHOST_E_HOST_MISSING ||
                  hr == GDKHOST_E_PROC_MISSING,
              "the System32 GameInput forwarder succeeds or fails closed");
        if (hr == GDKHOST_S_OK && system_gameinput) {
            void** vtbl = *(void***)system_gameinput;
            if (vtbl && vtbl[2]) {
                typedef uint32_t (GDKHOST_CALL* fn_release)(void*);
                ((fn_release)vtbl[2])(system_gameinput);
            }
        } else {
            check(system_gameinput == NULL,
                  "a failed System32 GameInputCreate leaves NULL");
        }
    }
}

static void test_offline(void)
{
    const char* offline_argv[] = { "test", "--offline" };
    const char* online_argv[] = { "test", "--online" };
    const char* off_argv[] = { "test", "--offline=0" };
    const char* junk_argv[] = { "test", "--offline=maybe" };
    gdkhost_xasync_block async_block;
    void* user = NULL;
    void* provider = NULL;
    void* store = NULL;

    printf("\n[offline policy]\n");
    gdkhost_set_log(capture_log);
    gdkhost_offline_reset();
    gdkhost_offline_set_enabled(0);
    check(gdkhost_offline_get_enabled() == 0, "offline policy defaults to off");

    check(gdkhost_offline_parse_cli(2, offline_argv) == 1,
          "--offline is recognised");
    check(gdkhost_offline_get_enabled() == 1, "--offline enables the policy");
    check(gdkhost_offline_parse_cli(2, online_argv) == 1,
          "--online is recognised");
    check(gdkhost_offline_get_enabled() == 0, "--online disables the policy");
    check(gdkhost_offline_parse_cli(2, off_argv) == 1,
          "--offline=0 is recognised");
    check(gdkhost_offline_get_enabled() == 0, "--offline=0 keeps it off");
    check(gdkhost_offline_parse_cli(2, junk_argv) == 0,
          "an unknown --offline= value is ignored");
    check(gdkhost_offline_parse_cli(0, NULL) == 0,
          "NULL CLI is a no-op");

    /* Disabled: every synthetic path fails closed. */
    memset(&async_block, 0, sizeof async_block);
    check_hr(gdkhost_xuser_add_async(0, &async_block), GDKHOST_E_ACCESSDENIED,
             "disabled: XUserAddAsync fails closed");
    memset(&async_block, 0, sizeof async_block);
    check_hr(gdkhost_xgamesave_initialize_provider_async(
                 NULL, "SCID", 0, &async_block),
             GDKHOST_E_ACCESSDENIED,
             "disabled: XGameSaveInitializeProviderAsync fails closed");
    store = (void*)(uintptr_t)1;
    check_hr(gdkhost_xstore_create_context(NULL, &store),
             GDKHOST_E_ACCESSDENIED, "disabled: Store fails closed");
    check(store == NULL, "disabled: Store context is NULL");
    check(gdkhost_xsystem_get_device_type() == GDKHOST_XSYSTEM_DEVICE_TYPE_PC,
          "XSystemGetDeviceType reports Pc");

    /* Enabled: synthetic local profile and local save provider only. */
    gdkhost_offline_set_enabled(1);
    {
        double started = now_ms();
        memset(&async_block, 0, sizeof async_block);
        check_hr(gdkhost_xuser_add_async(0, &async_block), GDKHOST_S_OK,
                 "enabled: XUserAddAsync begins");
        user = NULL;
        check_hr(gdkhost_xuser_add_result(&async_block, &user), GDKHOST_S_OK,
                 "enabled: XUserAddResult returns a profile");
        check(now_ms() - started < 500.0,
              "XUserAddAsync is silent and local (no sign-in wait)");
        check(user != NULL, "enabled: synthetic profile is non-NULL");
        check_hr(gdkhost_xuser_close_handle(user), GDKHOST_S_OK,
                 "synthetic profile closes cleanly");
    }

    {
        double started = now_ms();
        memset(&async_block, 0, sizeof async_block);
        check_hr(gdkhost_xgamesave_initialize_provider_async(
                     user, "SCID", 0, &async_block),
                 GDKHOST_S_OK, "enabled: XGameSaveInitializeProviderAsync begins");
        provider = NULL;
        check_hr(gdkhost_xgamesave_initialize_provider_result(&async_block,
                                                              &provider),
                 GDKHOST_S_OK, "enabled: provider result returns a handle");
        check(now_ms() - started < 500.0,
              "XGameSave provider completes locally (no cloud sync)");
        check(provider != NULL, "enabled: local provider is non-NULL");
        check(gdkhost_xgamesave_provider_path(provider) != NULL &&
                  gdkhost_xgamesave_provider_path(provider)[0] != '\0',
              "enabled: local provider has a path");
        check(gdkhost_xgamesave_provider_path(provider) != NULL &&
                  (strstr(gdkhost_xgamesave_provider_path(provider), "gdkhost") !=
                       NULL ||
                   strstr(gdkhost_xgamesave_provider_path(provider), "saves") !=
                       NULL),
              "enabled: the provider path is the local save directory");
        check_hr(gdkhost_xgamesave_close_provider(provider), GDKHOST_S_OK,
                 "enabled: local provider closes cleanly");
    }

    {
        double started = now_ms();
        store = (void*)(uintptr_t)1;
        check_hr(gdkhost_xstore_create_context(user, &store), GDKHOST_E_OFFLINE,
                 "enabled: Store still fails closed with E_OFFLINE");
        check(now_ms() - started < 100.0,
              "XStoreCreateContext fails instantly (no Store/Live call)");
        check(store == NULL, "enabled: Store context is still NULL");
    }
    check(gdkhost_xsystem_get_device_type() == GDKHOST_XSYSTEM_DEVICE_TYPE_PC,
          "enabled: XSystemGetDeviceType still reports Pc");

    {
        gdkhost_offline_info info;
        memset(&info, 0, sizeof info);
        info.struct_size = (uint32_t)sizeof info;
        check_hr(gdkhost_offline_get_info(&info), GDKHOST_S_OK,
                 "offline info readable");
        check(info.enabled == 1u, "offline info reports enabled");
        check(info.user_adds != 0u && info.gamesave_providers != 0u &&
                  info.store_denied != 0u,
              "offline counters record the gated calls");
    }
    check(g_offline_logs > 0, "offline gating is logged");

    gdkhost_offline_set_enabled(0);
    gdkhost_set_log(NULL);
}

static double now_ms(void)
{
    LARGE_INTEGER counter;
    LARGE_INTEGER frequency;
    if (!QueryPerformanceFrequency(&frequency) || frequency.QuadPart == 0) {
        return 0.0;
    }
    QueryPerformanceCounter(&counter);
    return (double)counter.QuadPart * 1000.0 / (double)frequency.QuadPart;
}

static LONG g_net_callbacks;
static gdkhost_xnetworking_connectivity_hint g_net_hint;

static void GDKHOST_CALL net_hint_callback(
    void* context, const gdkhost_xnetworking_connectivity_hint* hint)
{
    InterlockedIncrement(&g_net_callbacks);
    if (hint) g_net_hint = *hint;
    if (context) SetEvent((HANDLE)context);
}

static void test_networking_offline(void)
{
    gdkhost_xnetworking_connectivity_hint hint;
    gdkhost_xtaskqueue_registration_token token;
    HANDLE done;
    double started;
    double elapsed;

    _Static_assert(sizeof(gdkhost_xnetworking_connectivity_hint) == 16,
                   "XNetworkingConnectivityHint is 16 bytes");
    _Static_assert(offsetof(gdkhost_xnetworking_connectivity_hint,
                            connectivity_level) == 0x00,
                   "connectivityLevel at +0x00");
    _Static_assert(offsetof(gdkhost_xnetworking_connectivity_hint,
                            connectivity_cost) == 0x04,
                   "connectivityCost at +0x04");
    _Static_assert(offsetof(gdkhost_xnetworking_connectivity_hint,
                            iana_interface_type) == 0x08,
                   "ianaInterfaceType at +0x08");
    _Static_assert(offsetof(gdkhost_xnetworking_connectivity_hint,
                            network_initialized) == 0x0C,
                   "networkInitialized at +0x0C");
    _Static_assert(offsetof(gdkhost_xnetworking_connectivity_hint,
                            roaming) == 0x0F,
                   "roaming at +0x0F");

    printf("\n[networking: instant offline answer]\n");
    memset(&hint, 0xAA, sizeof hint);
    started = now_ms();
    check_hr(gdkhost_xnetworking_get_connectivity_hint(&hint), GDKHOST_S_OK,
             "XNetworkingGetConnectivityHint succeeds locally");
    elapsed = now_ms() - started;
    check(elapsed < 100.0,
          "XNetworkingGetConnectivityHint returns immediately (no socket)");
    check(hint.connectivity_level == GDKHOST_XNETWORK_CONNECTIVITY_NONE,
          "connectivityLevel is None");
    check(hint.connectivity_cost == GDKHOST_XNETWORK_COST_UNRESTRICTED,
          "connectivityCost is Unrestricted");
    check(hint.iana_interface_type == 0u, "ianaInterfaceType is 0");
    check(hint.network_initialized == 1u,
          "networkInitialized is true so a title does not wait for a network");
    check(hint.approaching_data_limit == 0u && hint.over_data_limit == 0u &&
              hint.roaming == 0u,
          "no data-limit or roaming flags");
    check_hr(gdkhost_xnetworking_get_connectivity_hint(NULL),
             GDKHOST_E_POINTER, "a NULL hint is E_POINTER");
    check_hr(gdkhost_xnetworking_get_connectivity_hint(
                 (gdkhost_xnetworking_connectivity_hint*)(uintptr_t)0x30),
             GDKHOST_E_INVALIDARG,
             "a non-writable hint is E_INVALIDARG");

    memset(&token, 0, sizeof token);
    memset(&g_net_hint, 0, sizeof g_net_hint);
    g_net_callbacks = 0;
    done = CreateEventW(NULL, TRUE, FALSE, NULL);
    started = now_ms();
    check_hr(gdkhost_xnetworking_register_connectivity_hint_changed(
                 NULL, done, net_hint_callback, &token),
             GDKHOST_S_OK, "register delivers the initial notification");
    elapsed = now_ms() - started;
    check(elapsed < 100.0, "register returns immediately");
    check(token.token != 0u, "register returns a non-zero token");
    if (done) {
        check(WaitForSingleObject(done, 2000) == WAIT_OBJECT_0,
              "the initial callback ran");
    }
    check(g_net_callbacks == 1, "exactly one initial callback was delivered");
    check(g_net_hint.connectivity_level == GDKHOST_XNETWORK_CONNECTIVITY_NONE &&
              g_net_hint.network_initialized == 1u,
          "the callback saw the offline hint");
    check(gdkhost_xnetworking_unregister_connectivity_hint_changed(token, 1u) ==
              GDKHOST_TRUE,
          "unregister with a live token returns true");
    check(gdkhost_xnetworking_unregister_connectivity_hint_changed(token, 0u) ==
              GDKHOST_TRUE,
          "unregister never blocks or reports pending");
    {
        gdkhost_xtaskqueue_registration_token zero;
        zero.token = 0u;
        check(gdkhost_xnetworking_unregister_connectivity_hint_changed(
                  zero, 1u) == GDKHOST_FALSE,
              "a zero token was never issued and returns false");
    }
    if (done) CloseHandle(done);

    /* The documented sample registers through an Immediate task queue. */
    {
        gdkhost_xtaskqueue_handle queue = NULL;
        gdkhost_xtaskqueue_registration_token queue_token;
        HANDLE queue_done = CreateEventW(NULL, TRUE, FALSE, NULL);
        gdkhost_hresult queue_hr = gdkhost_xtaskqueue_create(
            GDKHOST_XTASKQUEUE_MODE_IMMEDIATE,
            GDKHOST_XTASKQUEUE_MODE_IMMEDIATE, &queue);
        g_net_callbacks = 0;
        memset(&g_net_hint, 0, sizeof g_net_hint);
        if (queue_hr == GDKHOST_S_OK && queue != NULL) {
            memset(&queue_token, 0, sizeof queue_token);
            check_hr(gdkhost_xnetworking_register_connectivity_hint_changed(
                         queue, queue_done, net_hint_callback, &queue_token),
                     GDKHOST_S_OK,
                     "register through an Immediate XTaskQueue succeeds");
            check(queue_token.token != 0u,
                  "queue registration returns a non-zero token");
            if (queue_done) {
                check(WaitForSingleObject(queue_done, 2000) == WAIT_OBJECT_0,
                      "the queued initial callback ran");
            }
            check(g_net_callbacks == 1 &&
                      g_net_hint.network_initialized == 1u,
                  "the queued callback saw the offline hint exactly once");
            check(gdkhost_xnetworking_unregister_connectivity_hint_changed(
                      queue_token, 1u) == GDKHOST_TRUE,
                  "queue registration unregisters immediately");
            gdkhost_xtaskqueue_close_handle(queue);
        } else {
            printf("ok    Immediate XTaskQueue unavailable; queue path skipped\n");
        }
        if (queue_done) CloseHandle(queue_done);
    }
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    printf("gdk-host %s platform test\n", gdkhost_version());

    test_topology();
    test_timing();
    test_input();
    test_offline();
    test_networking_offline();

    printf("\n--- summary ---\n");
    printf("checks: %ld  failures: %ld\n", (long)g_checks, (long)g_failures);
    if (g_failures) {
        printf("RESULT: FAIL\n");
        return 1;
    }
    printf("RESULT: PASS\n");
    return 0;
}
