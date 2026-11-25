/* tlscarrier.c -- a static-TLS slot carrier for companion DLLs.
 *
 * A PE module has exactly one implicit TLS slot.  guest-loader already lends
 * its own slot to the main guest; companion DLLs need further slots, so the
 * loader loads copies of this tiny DLL (gl_tlscarrier1.dll ...) on demand.
 * Each copy is a distinct module to the OS loader and therefore receives its
 * own ntdll-owned per-thread block.  The 64 KiB template is the maximum TLS
 * block a companion may use; the loader refuses a larger one by name rather
 * than running with broken gs:[0x58] data.
 *
 * This file is compiled by build.ps1; it contains no game code.
 */
#include <windows.h>

#define GL_CARRIER_TLS 0x10000

__attribute__((section(".tls$GLC"), used, aligned(64)))
char gl_carrier_tls[GL_CARRIER_TLS];

__declspec(dllexport) int gl_tlscarrier_abi(void)
{
    return 1;
}

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, LPVOID reserved)
{
    (void)module;
    (void)reason;
    (void)reserved;
    return TRUE;
}
