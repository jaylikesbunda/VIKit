/* gdkabi/era_boundary.h -- ERA / platform-launch / licensing boundary.
 *
 * Every function here represents a control that authorises execution or
 * licenses content on the Xbox platform:
 *
 *     GamingProxyApp activation
 *     IEraControlStatic::StartEraVm
 *     xvmctrl IOCTL 0x150100 (LAUNCH_ERA_VM)
 *     IGameOsManager::SetupAndLaunchGame
 *     IEraAppControl::Activate / CompleteLaunchAndActivate
 *     IXboxSRAManager::Attach
 *     package catalog / BootES / EraOS image / CIK
 *
 * They are declared ONLY so the map is explicit and so a port cannot
 * accidentally treat them as "just another missing DLL".  The implementations
 * always fail closed with GDKABI_E_BOUNDARY.  Do not patch, hook, emulate or
 * bypass them; doing so is a DRM/licensing circumvention, not compatibility.
 */
#ifndef GDKABI_ERA_BOUNDARY_H
#define GDKABI_ERA_BOUNDARY_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Compile-time statement: this layer provides no ERA VM. */
#define GDKABI_ERA_AVAILABLE 0

/* All of the following return GDKABI_E_BOUNDARY and log the refusal. */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_era_start_vm(
    const char* boot_xvd_path, const char* package_full_name,
    const char* aumid, uint64_t max_title_memory);

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_era_setup_and_launch_game(
    const char* package_full_name, const char* executable_name);

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_era_activate_app(void);

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_era_sram_attach(
    const char* package_full_name);

/* Introspection for audits: the canonical list of refused controls. */
typedef struct gdkabi_boundary_entry {
    const char* control;
    const char* why;
} gdkabi_boundary_entry;

GDKABI_API uint32_t GDKABI_CALL gdkabi_boundary_count(void);
GDKABI_API const gdkabi_boundary_entry* GDKABI_CALL gdkabi_boundary_table(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_ERA_BOUNDARY_H */
