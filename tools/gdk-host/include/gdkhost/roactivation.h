/* gdkhost/roactivation.h -- WinRT activation for the C++/CX runtime.
 *
 * A C++/CX (vccorlib140.dll) title reaches its runtime classes through
 * combase.dll!RoGetActivationFactory / RoActivateInstance.  On a console those
 * calls are answered by the platform; on a PC host the class may be
 * unregistered, and a failed activation inside the C++/CX startup path is not
 * survivable for the title.
 *
 * This module installs a detour on both combase entry points and decides, per
 * class name:
 *
 *   * a vccorlib / Microsoft.VCLibs class  -> ask the real vccorlib140.dll's
 *     DllGetActivationFactory.  When that module is present and exports the
 *     entry point the factory is returned unchanged ("resolve cleanly").
 *   * the same class with no module/entry point, or a failing factory
 *     -> *factory = NULL and CLASS_E_CLASSNOTAVAILABLE ("fail closed": the
 *     documented "class not registered" HRESULT, never a guessed object).
 *   * every other class name -> the original combase implementation, byte for
 *     byte (the detour only owns the vccorlib names).
 *
 * The detour is deliberately conservative: it only patches a target whose
 * prologue it can relocate (a short whitelist of position-independent x64
 * prologues).  If the prologue is not recognised the install refuses with
 * E_NOTIMPL and leaves combase untouched -- an unpatched combase is the safe
 * state, so nothing is ever half-patched.
 *
 * Nothing here reads a package, an XVC or a manifest.
 */
#ifndef GDKHOST_ROACTIVATION_H
#define GDKHOST_ROACTIVATION_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* CLASS_E_CLASSNOTAVAILABLE: the documented "class not registered". */
#define GDKHOST_CLASS_E_CLASSNOTAVAILABLE ((gdkhost_hresult)0x80040154)

typedef struct gdkhost_ro_activation_stats {
    uint32_t struct_size;
    uint32_t version;              /* 1 */
    uint32_t installed;
    uint32_t hook_factory;         /* RoGetActivationFactory detoured */
    uint32_t hook_instance;        /* RoActivateInstance detoured */
    uint32_t vccorlib_calls;
    uint32_t vccorlib_resolved;    /* a real factory was returned */
    uint32_t vccorlib_refused;     /* fail-closed CLASS_E_CLASSNOTAVAILABLE */
    uint32_t passthrough_calls;
    uint32_t module_loaded;        /* vccorlib140.dll present */
    uint32_t factory_export;       /* DllGetActivationFactory present */
    uint32_t last_win32_error;
    gdkhost_hresult last_hresult;
} gdkhost_ro_activation_stats;

#define GDKHOST_RO_ACTIVATION_STATS_VERSION 1u

/* Install/remove the detour.  S_OK when installed; E_NOTIMPL when a target's
 * prologue cannot be relocated safely (nothing is patched in that case);
 * E_HOST_MISSING when combase.dll or its exports are absent. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_ro_activation_install(void);
GDKHOST_API void GDKHOST_CALL gdkhost_ro_activation_uninstall(void);
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_ro_activation_installed(void);
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_ro_activation_get_stats(
    gdkhost_ro_activation_stats* stats);

/* The decision logic, without an HSTRING, so it is unit-testable and usable
 * from host code that already has a wide class name. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_ro_activation_factory_for_name(const wchar_t* class_name,
                                       const gdkhost_guid* iid,
                                       void** factory);
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_ro_activation_instance_for_name(const wchar_t* class_name,
                                        void** instance);

/* 1 when the name belongs to the C++/CX runtime (vccorlib / Microsoft.VCLibs),
 * case-insensitively. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_ro_activation_is_vccorlib(
    const wchar_t* class_name);

/* The combase-ABI entry points the detour jumps to.  HSTRING is passed
 * through unchanged; the string is read with combase's own
 * WindowsGetStringRawBuffer. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_ro_get_activation_factory_hook(void* hstring,
                                       const gdkhost_guid* iid, void** factory);
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_ro_activate_instance_hook(void* hstring, void** instance);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_ROACTIVATION_H */
