/* fx_guestlib2 -- the second-level companion DLL.
 *
 * Mapped recursively because fx_guestlib.dll imports FxGuest2Mul.  It has its
 * own implicit TLS variable, TLS callback and DllMain, so the loader must
 * allocate a second companion TLS slot and run the module's own attach path.
 */
#include <windows.h>

static volatile LONG g_dllmain_count;
static volatile LONG g_tls_callback_count;
static __thread int g_tls2 = 0x2222;

static void NTAPI tls_callback(PVOID module, DWORD reason, PVOID reserved)
{
    (void)module;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        InterlockedIncrement(&g_tls_callback_count);
        g_tls2 += 2;
    }
}

PIMAGE_TLS_CALLBACK g_tls_callback_entry
    __attribute__((section(".CRT$XLB"), used)) = tls_callback;

__declspec(dllexport) int FxGuest2Mul(int value)
{
    return value * 2;
}

__declspec(dllexport) int FxGuest2Get(void)
{
    return g_tls2;
}

__declspec(dllexport) void FxGuest2Set(int value)
{
    g_tls2 = value;
}

__declspec(dllexport) int FxGuest2DllMainCount(void)
{
    return (int)g_dllmain_count;
}

__declspec(dllexport) int FxGuest2TlsCallbackCount(void)
{
    return (int)g_tls_callback_count;
}

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, LPVOID reserved)
{
    (void)module;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) InterlockedIncrement(&g_dllmain_count);
    return TRUE;
}
