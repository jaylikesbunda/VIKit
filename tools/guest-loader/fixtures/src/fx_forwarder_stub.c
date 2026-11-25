/* fx_forwarder_stub -- a DLL whose only export is the forwarder in
 * fx_forwarder_export.def.  A real DllMain keeps LoadLibrary happy. */
#include <windows.h>

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, LPVOID reserved)
{
    (void)module;
    (void)reason;
    (void)reserved;
    return TRUE;
}
