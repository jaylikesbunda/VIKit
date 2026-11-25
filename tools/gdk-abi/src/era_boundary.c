/* era_boundary.c -- the platform-launch / licensing boundary.
 *
 * Every function here exists to record a refusal, not to work.  Returning
 * GDKABI_E_BOUNDARY is the contract; tests assert it.  Do not "fix" this file.
 */
#include "gdkabi_internal.h"

static const gdkabi_boundary_entry g_table[] = {
    { "GamingProxyApp.Application.EntryPoint",
      "UWP class activation owned by the SystemOS era proxy; not an API." },
    { "IEraControlStatic::StartEraVm",
      "Boots a GameOS VM; requires the Xbox hypervisor and a signed EraOS image." },
    { "xvmctrl IOCTL 0x150100 (LAUNCH_ERA_VM)",
      "Kernel VM creation; no user-mode equivalent." },
    { "IGameOsManager::SetupAndLaunchGame",
      "GameOS package mount + process creation inside the VM." },
    { "IEraAppControl::Activate",
      "ERA app lifecycle hand-off inside GameOS." },
    { "IXboxSRAManager::Attach",
      "Secure Resource Access Manager: entitlement / secure-resource broker." },
    { "XUserAddAsync / XUserGetTokenAndSignatureAsync",
      "Xbox Live identity and authentication." },
    { "XStore* entitlement queries",
      "Store licensing; forging entitlements is circumvention." },
    { "XGameSave* cloud saves",
      "Platform cloud service." },
    { "Catalog000.bin / package catalog",
      "Code-integrity and licensing catalog; never synthesise or patch." },
    { "gameos.xvd / CIK / retail ODK",
      "Encrypted signed OS image; decryption is out of scope and unlawful." },
};

uint32_t GDKABI_CALL gdkabi_boundary_count(void)
{
    return (uint32_t)(sizeof g_table / sizeof g_table[0]);
}

const gdkabi_boundary_entry* GDKABI_CALL gdkabi_boundary_table(void)
{
    return g_table;
}

gdkabi_hresult GDKABI_CALL gdkabi_era_start_vm(
    const char* boot_xvd_path, const char* package_full_name,
    const char* aumid, uint64_t max_title_memory)
{
    (void)boot_xvd_path; (void)package_full_name; (void)aumid;
    (void)max_title_memory;
    GDKABI_REFUSE("IEraControlStatic::StartEraVm");
    return GDKABI_E_BOUNDARY;
}

gdkabi_hresult GDKABI_CALL gdkabi_era_setup_and_launch_game(
    const char* package_full_name, const char* executable_name)
{
    (void)package_full_name; (void)executable_name;
    GDKABI_REFUSE("IGameOsManager::SetupAndLaunchGame");
    return GDKABI_E_BOUNDARY;
}

gdkabi_hresult GDKABI_CALL gdkabi_era_activate_app(void)
{
    GDKABI_REFUSE("IEraAppControl::Activate");
    return GDKABI_E_BOUNDARY;
}

gdkabi_hresult GDKABI_CALL gdkabi_era_sram_attach(const char* package_full_name)
{
    (void)package_full_name;
    GDKABI_REFUSE("IXboxSRAManager::Attach");
    return GDKABI_E_BOUNDARY;
}
