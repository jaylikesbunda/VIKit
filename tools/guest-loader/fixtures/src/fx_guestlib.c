/* fx_guestlib -- the first-level companion DLL.
 *
 * Imports a second companion (fx_guestlib2.dll) and a hosted source-ABI
 * symbol (xmem.dll!XMemAlloc), so mapping it exercises recursion, the same
 * import binder and the same ABI gate as the main image.  It also owns a TLS
 * variable, a TLS callback and a DllMain, and answers address-to-module
 * queries about itself.
 */
#include <windows.h>

__declspec(dllimport) int FxGuest2Mul(int value);
__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);
__declspec(dllimport) PVOID RtlPcToFileHeader(PVOID pc, PVOID* base);

extern IMAGE_DOS_HEADER __ImageBase;

static volatile LONG g_dllmain_count;
static volatile LONG g_tls_callback_count;
static __thread int g_tls = 0x1111;

static void NTAPI tls_callback(PVOID module, DWORD reason, PVOID reserved)
{
    (void)module;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        InterlockedIncrement(&g_tls_callback_count);
        g_tls += 1;
    }
}

PIMAGE_TLS_CALLBACK g_tls_callback_entry
    __attribute__((section(".CRT$XLB"), used)) = tls_callback;

__declspec(dllexport) int FxGuestAdd(int value)
{
    void* memory = XMemAlloc(32, 0);
    if (memory) XMemFree(memory, 0);
    return FxGuest2Mul(value) + 2;
}

__declspec(dllexport) int FxGuestGet(void)
{
    return g_tls;
}

__declspec(dllexport) void FxGuestSet(int value)
{
    g_tls = value;
}

__declspec(dllexport) int FxGuestDllMainCount(void)
{
    return (int)g_dllmain_count;
}

__declspec(dllexport) int FxGuestTlsCallbackCount(void)
{
    return (int)g_tls_callback_count;
}

__declspec(dllexport) int FxGuestCheckAddress(void)
{
    HMODULE h = NULL;
    PVOID base = NULL;
    if (!GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                            GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            (LPCSTR)(void*)&FxGuestAdd, &h))
        return 1;
    if (h != (HMODULE)&__ImageBase) return 2;
    if (RtlPcToFileHeader((PVOID)&FxGuestAdd, &base) != (PVOID)&__ImageBase ||
        base != (PVOID)&__ImageBase)
        return 3;
    return 0;
}

BOOL WINAPI DllMain(HINSTANCE module, DWORD reason, LPVOID reserved)
{
    (void)module;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) InterlockedIncrement(&g_dllmain_count);
    return TRUE;
}
