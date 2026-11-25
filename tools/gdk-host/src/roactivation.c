/* roactivation.c -- combase.dll!RoGetActivationFactory / RoActivateInstance
 * detour for the C++/CX runtime (vccorlib140.dll).  See
 * gdkhost/roactivation.h for the policy.
 *
 * Safety rules this file follows:
 *
 *   1. Only combase.dll from %SystemRoot%\System32 is touched.
 *   2. A target is patched only when its first instruction(s) can be copied
 *      verbatim into a trampoline (position-independent prologues from a small
 *      whitelist).  Anything else is refused and left untouched.
 *   3. The page is made writable only for the duration of the two memcpy
 *      calls and restored to its original protection afterwards.
 *   4. Only class names that belong to the C++/CX runtime are answered here;
 *      every other name is forwarded to the original code.
 *   5. A vccorlib class never produces a guessed object: either the real
 *      module's DllGetActivationFactory returns a factory, or the call fails
 *      with CLASS_E_CLASSNOTAVAILABLE and a NULL out pointer.
 */
#include "internal.h"
#include "gdkhost/roactivation.h"

#include <stdlib.h>
#include <wchar.h>

/* Bytes read/saved around a patch site.  A prologue may need more than the
 * 12-byte jump (combase!RoGetActivationFactory is 18: five pushes, a
 * sub rsp and one RIP-relative mov), so the window is wider than the jump. */
#define RO_PATCH_MAX 32u

typedef long (WINAPI* fn_ro_factory)(void* hstring, const gdkhost_guid* iid,
                                     void** factory);
typedef long (WINAPI* fn_ro_instance)(void* hstring, void** instance);
typedef long (WINAPI* fn_dll_get_activation_factory)(void* hstring,
                                                     const gdkhost_guid* iid,
                                                     void** factory);
typedef const wchar_t* (WINAPI* fn_get_string_raw_buffer)(void* hstring,
                                                          uint32_t* length);
typedef long (WINAPI* fn_create_string)(const wchar_t* source,
                                        uint32_t length, void** hstring);
typedef void (WINAPI* fn_delete_string)(void* hstring);

/* IActivationFactory::ActivateInstance is vtable slot 6:
 * IUnknown(0..2), GetIids(3), GetRuntimeClassName(4), GetTrustLevel(5),
 * ActivateInstance(6).  Public and stable. */
#define IACTIVATIONFACTORY_ACTIVATE_INSTANCE_SLOT 6u

typedef struct ro_state {
    SRWLOCK lock;
    HMODULE combase;
    fn_ro_factory original_factory;
    fn_ro_instance original_instance;
    fn_get_string_raw_buffer get_raw;
    fn_create_string create_string;
    fn_delete_string delete_string;

    void* factory_trampoline;
    void* instance_trampoline;
    void* factory_target;
    void* instance_target;
    unsigned char factory_saved[RO_PATCH_MAX];
    unsigned char instance_saved[RO_PATCH_MAX];
    unsigned factory_length;
    unsigned instance_length;
    uint32_t factory_patched;
    uint32_t instance_patched;

    HMODULE vccorlib;
    fn_dll_get_activation_factory vccorlib_factory;

    uint32_t vccorlib_calls;
    uint32_t vccorlib_resolved;
    uint32_t vccorlib_refused;
    uint32_t passthrough_calls;
    uint32_t last_win32_error;
    gdkhost_hresult last_hresult;
} ro_state;

static ro_state g_ro = { .lock = SRWLOCK_INIT };

/* ------------------------------------------------------------------ */
/* name classification                                                */
/* ------------------------------------------------------------------ */
static wchar_t lower_w(wchar_t c)
{
    if (c >= L'A' && c <= L'Z') return (wchar_t)(c - L'A' + L'a');
    return c;
}

static int contains_ci(const wchar_t* text, const wchar_t* needle)
{
    size_t i;
    size_t j;
    if (!text || !needle || !needle[0]) return 0;
    for (i = 0; text[i]; ++i) {
        for (j = 0; needle[j]; ++j) {
            if (!text[i + j]) return 0;
            if (lower_w(text[i + j]) != lower_w(needle[j])) break;
        }
        if (!needle[j]) return 1;
    }
    return 0;
}

gdkhost_bool GDKHOST_CALL gdkhost_ro_activation_is_vccorlib(
    const wchar_t* class_name)
{
    if (!class_name || !class_name[0]) return GDKHOST_FALSE;
    if (contains_ci(class_name, L"vccorlib")) return GDKHOST_TRUE;
    if (contains_ci(class_name, L"microsoft.vclibs")) return GDKHOST_TRUE;
    return GDKHOST_FALSE;
}

/* ------------------------------------------------------------------ */
/* the real C++/CX module                                             */
/* ------------------------------------------------------------------ */
/* Caller holds g_ro.lock exclusively.
 *
 * Only a module the *title* already loaded is used.  Loading vccorlib140.dll
 * here would inject a C++/CX runtime the title never asked for, and calling
 * an uninitialised copy's DllGetActivationFactory is not safe (it can fault
 * on a class it does not know).  If the title uses C++/CX the module is
 * already resident and its factory is the one the title expects; otherwise
 * the call fails closed with CLASS_E_CLASSNOTAVAILABLE. */
static int ensure_vccorlib_locked(void)
{
    if (g_ro.vccorlib) return 1;
    g_ro.vccorlib = (HMODULE)GetModuleHandleW(L"vccorlib140.dll");
    if (!g_ro.vccorlib) {
        g_ro.last_win32_error = ERROR_MOD_NOT_FOUND;
        return 0;
    }
    g_ro.vccorlib_factory = (fn_dll_get_activation_factory)
        gdkhost__symbol(g_ro.vccorlib, "DllGetActivationFactory");
    if (!g_ro.vccorlib_factory) {
        g_ro.last_win32_error = GetLastError();
        return 0;
    }
    return 1;
}

/* Caller holds g_ro.lock exclusively. */
static void note_result_locked(gdkhost_hresult hr, int vccorlib, int resolved)
{
    g_ro.last_hresult = hr;
    if (vccorlib) {
        g_ro.vccorlib_calls += 1u;
        if (resolved) g_ro.vccorlib_resolved += 1u;
        else g_ro.vccorlib_refused += 1u;
    } else {
        g_ro.passthrough_calls += 1u;
    }
}

/* ------------------------------------------------------------------ */
/* decision logic                                                     */
/* ------------------------------------------------------------------ */
gdkhost_hresult GDKHOST_CALL
gdkhost_ro_activation_factory_for_name(const wchar_t* class_name,
                                       const gdkhost_guid* iid, void** factory)
{
    gdkhost_hresult hr = GDKHOST_CLASS_E_CLASSNOTAVAILABLE;
    void* hstring = NULL;
    uint32_t length = 0;

    if (!factory) return GDKHOST_E_POINTER;
    *factory = NULL;
    if (!class_name || !class_name[0]) return GDKHOST_E_INVALIDARG;

    AcquireSRWLockExclusive(&g_ro.lock);
    if (!gdkhost_ro_activation_is_vccorlib(class_name)) {
        note_result_locked(GDKHOST_E_INVALIDARG, 0, 0);
        ReleaseSRWLockExclusive(&g_ro.lock);
        return GDKHOST_E_INVALIDARG;
    }
    if (ensure_vccorlib_locked() && g_ro.create_string && g_ro.delete_string) {
        length = (uint32_t)wcslen(class_name);
        if (g_ro.create_string(class_name, length, &hstring) == 0 && hstring) {
            hr = (gdkhost_hresult)g_ro.vccorlib_factory(hstring, iid, factory);
            g_ro.delete_string(hstring);
        }
    }
    if (GDKHOST_FAILED(hr) || !*factory) {
        if (*factory) {
            /* A failed HRESULT must not leak the object it handed back. */
            typedef unsigned long (WINAPI* fn_release)(void* self);
            void** vtable = *(void***)*factory;
            fn_release release = (fn_release)(void*)vtable[2];
            if (release) (void)release(*factory);
        }
        *factory = NULL;
        hr = GDKHOST_CLASS_E_CLASSNOTAVAILABLE;
        note_result_locked(hr, 1, 0);
        gdkhost_log(1, "RoGetActivationFactory: a vccorlib class has no "
                       "registered factory; failing closed");
    } else {
        note_result_locked(hr, 1, 1);
    }
    ReleaseSRWLockExclusive(&g_ro.lock);
    return hr;
}

gdkhost_hresult GDKHOST_CALL
gdkhost_ro_activation_instance_for_name(const wchar_t* class_name,
                                        void** instance)
{
    gdkhost_hresult hr;
    void* factory = NULL;

    if (!instance) return GDKHOST_E_POINTER;
    *instance = NULL;
    if (!class_name || !class_name[0]) return GDKHOST_E_INVALIDARG;

    hr = gdkhost_ro_activation_factory_for_name(
        class_name, NULL, &factory);
    if (GDKHOST_FAILED(hr) || !factory) return GDKHOST_CLASS_E_CLASSNOTAVAILABLE;

    /* IActivationFactory::ActivateInstance.  The factory is a real COM object
     * owned by vccorlib140.dll, so its vtable is the documented one. */
    {
        typedef long (WINAPI* fn_activate)(void* self, void** instance_out);
        void** vtable = *(void***)factory;
        fn_activate activate =
            (fn_activate)(void*)vtable[IACTIVATIONFACTORY_ACTIVATE_INSTANCE_SLOT];
        if (!activate) {
            hr = GDKHOST_CLASS_E_CLASSNOTAVAILABLE;
        } else {
            hr = (gdkhost_hresult)activate(factory, instance);
            if (GDKHOST_FAILED(hr)) *instance = NULL;
        }
    }
    {
        typedef unsigned long (WINAPI* fn_release)(void* self);
        void** vtable = *(void***)factory;
        fn_release release = (fn_release)(void*)vtable[2];
        if (release) (void)release(factory);
    }
    return hr;
}

/* ------------------------------------------------------------------ */
/* combase-ABI hooks                                                  */
/* ------------------------------------------------------------------ */
gdkhost_hresult GDKHOST_CALL
gdkhost_ro_get_activation_factory_hook(void* hstring,
                                       const gdkhost_guid* iid, void** factory)
{
    const wchar_t* name = NULL;
    uint32_t length = 0;
    fn_ro_factory original;

    if (!factory) return GDKHOST_E_POINTER;
    *factory = NULL;

    AcquireSRWLockShared(&g_ro.lock);
    original = g_ro.original_factory;
    if (g_ro.get_raw && hstring) name = g_ro.get_raw(hstring, &length);
    ReleaseSRWLockShared(&g_ro.lock);

    if (name && gdkhost_ro_activation_is_vccorlib(name)) {
        return gdkhost_ro_activation_factory_for_name(name, iid, factory);
    }
    if (!original) return GDKHOST_E_HOST_MISSING;
    return (gdkhost_hresult)original(hstring, iid, factory);
}

gdkhost_hresult GDKHOST_CALL
gdkhost_ro_activate_instance_hook(void* hstring, void** instance)
{
    const wchar_t* name = NULL;
    uint32_t length = 0;
    fn_ro_instance original;

    if (!instance) return GDKHOST_E_POINTER;
    *instance = NULL;

    AcquireSRWLockShared(&g_ro.lock);
    original = g_ro.original_instance;
    if (g_ro.get_raw && hstring) name = g_ro.get_raw(hstring, &length);
    ReleaseSRWLockShared(&g_ro.lock);

    if (name && gdkhost_ro_activation_is_vccorlib(name)) {
        return gdkhost_ro_activation_instance_for_name(name, instance);
    }
    if (!original) return GDKHOST_E_HOST_MISSING;
    return (gdkhost_hresult)original(hstring, instance);
}

/* ------------------------------------------------------------------ */
/* detour installation                                                */
/* ------------------------------------------------------------------ */
/* Build `mov rax, imm64 ; jmp rax` (12 bytes). */
static void write_abs_jump(unsigned char* at, const void* target)
{
    uintptr_t address = (uintptr_t)target;
    at[0] = 0x48;
    at[1] = 0xB8;
    memcpy(at + 2, &address, sizeof address);
    at[10] = 0xFF;
    at[11] = 0xE0;
}

/* A prologue is only copied when every instruction in it is one of the
 * forms below: position-independent, or a RIP-relative mov whose disp32 we
 * can rebase.  Anything else is refused. */
typedef struct prologue_info {
    unsigned length;                /* bytes covered (whole instructions) */
    unsigned fixup_count;
    unsigned fixup_end[4];          /* offset just past the instruction */
    unsigned fixup_disp[4];         /* offset of the disp32 field */
} prologue_info;

/* Decode one instruction.  Returns its length, or 0 when unrecognised.
 * *rip_disp is set to the disp32 offset (relative to the instruction start)
 * when the instruction is RIP-relative. */
static unsigned instruction_length(const unsigned char* code, unsigned* rip_disp)
{
    *rip_disp = 0u;

    /* endbr64 */
    if (code[0] == 0xF3 && code[1] == 0x0F && code[2] == 0x1E &&
        code[3] == 0xFA) {
        return 4u;
    }
    /* nop / 66 90 */
    if (code[0] == 0x90) return 1u;
    if (code[0] == 0x66 && code[1] == 0x90) return 2u;

    /* push r64 (50..57) and the REX-prefixed r8..r15 form (41 50..57) */
    if (code[0] >= 0x50 && code[0] <= 0x57) return 1u;
    if (code[0] == 0x40 && code[1] >= 0x50 && code[1] <= 0x57) return 2u;
    if (code[0] == 0x41 && code[1] >= 0x50 && code[1] <= 0x57) return 2u;

    if (code[0] == 0x48 || code[0] == 0x4C || code[0] == 0x40 ||
        code[0] == 0x44) {
        unsigned char op = code[1];
        unsigned char modrm = code[2];

        /* mov [rsp+disp], r64 : 89 /r with SIB 24 */
        if (op == 0x89 && (modrm & 0x07u) == 0x04u && code[3] == 0x24) {
            if ((modrm & 0xC0u) == 0x40u) return 5u;   /* disp8 */
            if ((modrm & 0xC0u) == 0x80u) return 8u;   /* disp32 */
            return 4u;                                 /* no disp */
        }
        /* mov r64, [rsp+disp] : 8B /r with SIB 24 */
        if (op == 0x8B && (modrm & 0x07u) == 0x04u && code[3] == 0x24) {
            if ((modrm & 0xC0u) == 0x40u) return 5u;
            if ((modrm & 0xC0u) == 0x80u) return 8u;
            return 4u;
        }
        /* sub rsp, imm8 / imm32 */
        if (op == 0x83 && modrm == 0xEC) return 4u;
        if (op == 0x81 && modrm == 0xEC) return 7u;
        /* add rsp, imm8 / imm32 */
        if (op == 0x83 && modrm == 0xC4) return 4u;
        if (op == 0x81 && modrm == 0xC4) return 7u;
        /* mov rax, rsp */
        if (op == 0x8B && modrm == 0xC4) return 3u;
        /* mov rdi, rdi (hot-patch slot) */
        if (op == 0x8B && modrm == 0xFF) return 3u;
        /* lea rsp, [rsp+disp8] */
        if (op == 0x8D && modrm == 0x64 && code[3] == 0x24) return 5u;
        /* mov r64, [rip+disp32] : 8B /r with mod=00 rm=101 */
        if (op == 0x8B && (modrm & 0xC7u) == 0x05u) {
            *rip_disp = 3u;
            return 7u;
        }
        /* cmp [rip+disp32], ... / mov [rip+disp32], r64 : 89 /r mod=00 rm=101 */
        if (op == 0x89 && (modrm & 0xC7u) == 0x05u) {
            *rip_disp = 3u;
            return 7u;
        }
        /* mov r64, imm64 (B8+rd) */
        if (op >= 0xB8 && op <= 0xBF) return 10u;
    }
    return 0u;
}

/* Walk whole instructions until at least `need` bytes are covered. */
static int decode_prologue(const unsigned char* code, unsigned need,
                           prologue_info* out)
{
    unsigned offset = 0;

    memset(out, 0, sizeof *out);
    while (offset < need) {
        unsigned rip_disp = 0u;
        unsigned length = instruction_length(code + offset, &rip_disp);
        if (length == 0u) return 0;
        if (offset + length > RO_PATCH_MAX) return 0;
        if (rip_disp != 0u) {
            if (out->fixup_count >= GDKHOST_COUNTOF(out->fixup_end)) return 0;
            out->fixup_end[out->fixup_count] = offset + length;
            out->fixup_disp[out->fixup_count] = offset + rip_disp;
            out->fixup_count += 1u;
        }
        offset += length;
    }
    out->length = offset;
    return 1;
}

/* Allocate executable memory within +/-2 GiB of target so a rebased disp32
 * still reaches. */
static void* alloc_near(const void* target)
{
    SYSTEM_INFO info;
    uintptr_t granularity;
    uintptr_t base;
    int step;

    GetSystemInfo(&info);
    granularity = info.dwAllocationGranularity ? info.dwAllocationGranularity
                                               : 65536u;
    base = (uintptr_t)target & ~(granularity - 1u);
    for (step = 1; step <= 1024; ++step) {
        uintptr_t distance = (uintptr_t)step * granularity * 16u;
        int direction;
        for (direction = -1; direction <= 1; direction += 2) {
            uintptr_t candidate;
            void* got;
            intptr_t delta;

            if (direction < 0) {
                if (base < distance) continue;
                candidate = base - distance;
            } else {
                candidate = base + distance;
            }
            got = VirtualAlloc((void*)candidate, 4096,
                               MEM_COMMIT | MEM_RESERVE,
                               PAGE_EXECUTE_READWRITE);
            if (!got) continue;
            delta = (intptr_t)got - (intptr_t)target;
            if (delta < 0x70000000 && delta > -0x70000000) return got;
            VirtualFree(got, 0, MEM_RELEASE);
        }
    }
    return NULL;
}

static void* build_trampoline(const void* target, const prologue_info* info)
{
    unsigned char* code = (unsigned char*)alloc_near(target);
    unsigned i;

    if (!code) return NULL;
    memcpy(code, target, info->length);
    /* Rebase every RIP-relative disp32: the instruction keeps the same
     * absolute target because the trampoline is within +/-2 GiB. */
    for (i = 0; i < info->fixup_count; ++i) {
        int32_t* field = (int32_t*)(void*)(code + info->fixup_disp[i]);
        intptr_t delta = (intptr_t)target - (intptr_t)code;
        int64_t rebased = (int64_t)*field + (int64_t)delta;
        if (rebased > 0x7FFFFFFFll || rebased < -0x80000000ll) {
            VirtualFree(code, 0, MEM_RELEASE);
            return NULL;
        }
        *field = (int32_t)rebased;
    }
    write_abs_jump(code + info->length,
                   (const unsigned char*)target + info->length);
    FlushInstructionCache(GetCurrentProcess(), code, 4096);
    return code;
}

/* Patch one target.  Returns 1 when patched, 0 when refused. */
static int patch_target(void* target, const void* hook, void** trampoline_out,
                        unsigned char* saved_out, unsigned* length_out)
{
    prologue_info info;
    unsigned char saved[RO_PATCH_MAX];
    unsigned char patch[RO_PATCH_MAX];
    DWORD old_protect = 0;
    void* trampoline;

    if (!target || !hook || !trampoline_out) return 0;
    *trampoline_out = NULL;
    *length_out = 0u;
    memcpy(saved, target, RO_PATCH_MAX);

    if (!decode_prologue(saved, 12u, &info)) {
        gdkhost_log(1, "RoActivation: refusing to patch an unrecognised "
                       "prologue (the target is left untouched)");
        return 0;
    }
    trampoline = build_trampoline(target, &info);
    if (!trampoline) {
        gdkhost_log(1, "RoActivation: no trampoline within reach of the "
                       "target (the target is left untouched)");
        return 0;
    }

    memcpy(patch, saved, RO_PATCH_MAX);
    write_abs_jump(patch, hook);

    if (!VirtualProtect(target, RO_PATCH_MAX, PAGE_EXECUTE_READWRITE,
                        &old_protect)) {
        g_ro.last_win32_error = GetLastError();
        VirtualFree(trampoline, 0, MEM_RELEASE);
        return 0;
    }
    memcpy(target, patch, 12u);
    FlushInstructionCache(GetCurrentProcess(), target, RO_PATCH_MAX);
    VirtualProtect(target, RO_PATCH_MAX, old_protect, &old_protect);

    memcpy(saved_out, saved, RO_PATCH_MAX);
    *length_out = info.length;
    *trampoline_out = trampoline;
    return 1;
}

/* Undo one patch (used for the all-or-nothing rollback). */
static void restore_target(void* target, const unsigned char* saved)
{
    DWORD old_protect = 0;

    if (!target || !saved) return;
    if (!VirtualProtect(target, RO_PATCH_MAX, PAGE_EXECUTE_READWRITE,
                        &old_protect)) {
        return;
    }
    memcpy(target, saved, RO_PATCH_MAX);
    FlushInstructionCache(GetCurrentProcess(), target, RO_PATCH_MAX);
    VirtualProtect(target, RO_PATCH_MAX, old_protect, &old_protect);
}

gdkhost_hresult GDKHOST_CALL gdkhost_ro_activation_install(void)
{
    gdkhost_hresult result = GDKHOST_S_OK;
    void* trampoline = NULL;
    int factory_ok = 0;
    int instance_ok = 0;

    AcquireSRWLockExclusive(&g_ro.lock);
    if (g_ro.factory_patched || g_ro.instance_patched) {
        ReleaseSRWLockExclusive(&g_ro.lock);
        return GDKHOST_S_OK;
    }
    if (!g_ro.combase) {
        g_ro.combase = (HMODULE)gdkhost__load_system(L"combase.dll");
    }
    if (!g_ro.combase) {
        g_ro.last_win32_error = GetLastError();
        ReleaseSRWLockExclusive(&g_ro.lock);
        return GDKHOST_E_HOST_MISSING;
    }
    if (!g_ro.get_raw) {
        g_ro.get_raw = (fn_get_string_raw_buffer)
            gdkhost__symbol(g_ro.combase, "WindowsGetStringRawBuffer");
        g_ro.create_string = (fn_create_string)
            gdkhost__symbol(g_ro.combase, "WindowsCreateString");
        g_ro.delete_string = (fn_delete_string)
            gdkhost__symbol(g_ro.combase, "WindowsDeleteString");
    }
    if (!g_ro.original_factory) {
        g_ro.original_factory = (fn_ro_factory)
            gdkhost__symbol(g_ro.combase, "RoGetActivationFactory");
    }
    if (!g_ro.original_instance) {
        g_ro.original_instance = (fn_ro_instance)
            gdkhost__symbol(g_ro.combase, "RoActivateInstance");
    }
    if (!g_ro.original_factory || !g_ro.original_instance) {
        g_ro.last_hresult = GDKHOST_E_PROC_MISSING;
        ReleaseSRWLockExclusive(&g_ro.lock);
        return GDKHOST_E_PROC_MISSING;
    }

    /* All-or-nothing: a half-installed detour is worse than none, so a
     * failure on either target rolls the other one back. */
    g_ro.factory_target = (void*)g_ro.original_factory;
    factory_ok = patch_target(g_ro.factory_target,
                              (const void*)gdkhost_ro_get_activation_factory_hook,
                              &trampoline, g_ro.factory_saved,
                              &g_ro.factory_length);
    if (factory_ok) {
        g_ro.factory_trampoline = trampoline;
        g_ro.factory_patched = 1u;
        g_ro.original_factory = (fn_ro_factory)trampoline;
    } else {
        g_ro.factory_target = NULL;
        result = GDKHOST_E_NOTIMPL;
    }

    if (result == GDKHOST_S_OK) {
        trampoline = NULL;
        g_ro.instance_target = (void*)g_ro.original_instance;
        instance_ok = patch_target(
            g_ro.instance_target,
            (const void*)gdkhost_ro_activate_instance_hook, &trampoline,
            g_ro.instance_saved, &g_ro.instance_length);
        if (instance_ok) {
            g_ro.instance_trampoline = trampoline;
            g_ro.instance_patched = 1u;
            g_ro.original_instance = (fn_ro_instance)trampoline;
        } else {
            g_ro.instance_target = NULL;
            result = GDKHOST_E_NOTIMPL;
        }
    }

    if (result != GDKHOST_S_OK && factory_ok) {
        /* Roll the factory patch back so nothing is left patched. */
        restore_target(g_ro.factory_target, g_ro.factory_saved);
        if (g_ro.factory_trampoline) {
            VirtualFree(g_ro.factory_trampoline, 0, MEM_RELEASE);
            g_ro.factory_trampoline = NULL;
        }
        g_ro.original_factory = (fn_ro_factory)g_ro.factory_target;
        g_ro.factory_target = NULL;
        g_ro.factory_patched = 0u;
        g_ro.factory_length = 0u;
    }

    g_ro.last_hresult = result;
    ReleaseSRWLockExclusive(&g_ro.lock);

    gdkhost_log(result == GDKHOST_S_OK ? 2 : 1,
                result == GDKHOST_S_OK
                    ? "RoActivation: combase detour installed"
                    : "RoActivation: detour not installed (combase untouched)");
    return result;
}

void GDKHOST_CALL gdkhost_ro_activation_uninstall(void)
{
    /* The trampolines stay allocated: a thread could still be inside the
     * copied prologue.  Restoring the target bytes is what matters, and the
     * saved copy is the authoritative original. */
    AcquireSRWLockExclusive(&g_ro.lock);
    if (g_ro.factory_patched && g_ro.factory_target) {
        restore_target(g_ro.factory_target, g_ro.factory_saved);
        g_ro.original_factory = (fn_ro_factory)g_ro.factory_target;
        g_ro.factory_target = NULL;
        g_ro.factory_patched = 0u;
    }
    if (g_ro.instance_patched && g_ro.instance_target) {
        restore_target(g_ro.instance_target, g_ro.instance_saved);
        g_ro.original_instance = (fn_ro_instance)g_ro.instance_target;
        g_ro.instance_target = NULL;
        g_ro.instance_patched = 0u;
    }
    ReleaseSRWLockExclusive(&g_ro.lock);
}

gdkhost_bool GDKHOST_CALL gdkhost_ro_activation_installed(void)
{
    gdkhost_bool installed;
    AcquireSRWLockShared(&g_ro.lock);
    installed = (g_ro.factory_patched || g_ro.instance_patched)
                    ? GDKHOST_TRUE : GDKHOST_FALSE;
    ReleaseSRWLockShared(&g_ro.lock);
    return installed;
}

gdkhost_hresult GDKHOST_CALL gdkhost_ro_activation_get_stats(
    gdkhost_ro_activation_stats* stats)
{
    if (!stats) return GDKHOST_E_POINTER;
    if (stats->struct_size != 0 &&
        stats->struct_size < (uint32_t)sizeof *stats) {
        return GDKHOST_E_INVALIDARG;
    }
    if (stats->version != 0 &&
        stats->version > GDKHOST_RO_ACTIVATION_STATS_VERSION) {
        return GDKHOST_E_INVALIDARG;
    }
    AcquireSRWLockShared(&g_ro.lock);
    memset(stats, 0, sizeof *stats);
    stats->struct_size = (uint32_t)sizeof *stats;
    stats->version = GDKHOST_RO_ACTIVATION_STATS_VERSION;
    stats->installed = (g_ro.factory_patched || g_ro.instance_patched) ? 1u : 0u;
    stats->hook_factory = g_ro.factory_patched;
    stats->hook_instance = g_ro.instance_patched;
    stats->vccorlib_calls = g_ro.vccorlib_calls;
    stats->vccorlib_resolved = g_ro.vccorlib_resolved;
    stats->vccorlib_refused = g_ro.vccorlib_refused;
    stats->passthrough_calls = g_ro.passthrough_calls;
    stats->module_loaded = g_ro.vccorlib ? 1u : 0u;
    stats->factory_export = g_ro.vccorlib_factory ? 1u : 0u;
    stats->last_win32_error = g_ro.last_win32_error;
    stats->last_hresult = g_ro.last_hresult;
    ReleaseSRWLockShared(&g_ro.lock);
    return GDKHOST_S_OK;
}
