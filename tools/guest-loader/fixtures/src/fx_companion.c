/* fx_companion -- companion DLL mapping, recursion and multi-module TLS.
 *
 * The EXE imports FxGuestAdd from fx_guestlib.dll, which lives beside it and
 * is not a console module: the loader maps it, binds its imports (including
 * fx_guestlib2.dll and xmem.dll) and runs its TLS callback + DllMain.  This
 * fixture proves:
 *   - two companion DLLs are mapped recursively;
 *   - each module's implicit TLS is distinct (main / guestlib / guestlib2);
 *   - both companions' DllMain and TLS callbacks ran;
 *   - address->module queries resolve a companion function to its own base;
 *   - dynamic GetModuleHandle/LoadLibrary of an already-mapped companion
 *     returns the same base and GetModuleFileName names it.
 * Returns the number of failed checks (0 = pass).
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>

__declspec(dllimport) int FxGuestAdd(int value);
__declspec(dllimport) int FxGuestGet(void);
__declspec(dllimport) void FxGuestSet(int value);
__declspec(dllimport) int FxGuest2Get(void);
__declspec(dllimport) void FxGuest2Set(int value);
__declspec(dllimport) int FxGuestDllMainCount(void);
__declspec(dllimport) int FxGuest2DllMainCount(void);
__declspec(dllimport) int FxGuestTlsCallbackCount(void);
__declspec(dllimport) int FxGuest2TlsCallbackCount(void);
__declspec(dllimport) int FxGuestCheckAddress(void);
__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);

static __thread int g_main_tls = 0x3333;
static int g_fail;

#define CHECK(c, msg) do { if (!(c)) { g_fail++; printf("fx_companion: FAIL %s\n", msg); } \
                           else printf("fx_companion: ok   %s\n", msg); } while (0)

int main(void)
{
    HMODULE h1, h2, h3, h4 = NULL;
    char path[MAX_PATH];
    void* memory;
    int main_before, lib_before, lib2_before;

    memory = XMemAlloc(64, 0);
    if (memory) XMemFree(memory, 0);

    main_before = g_main_tls;
    lib_before = FxGuestGet();
    lib2_before = FxGuest2Get();
    CHECK(main_before != lib_before && lib_before != lib2_before &&
          main_before != lib2_before,
          "three modules start with distinct TLS data");

    g_main_tls = 0xAAAA;
    FxGuestSet(0xBBBB);
    FxGuest2Set(0xCCCC);
    CHECK(g_main_tls == 0xAAAA, "main image TLS round trip");
    CHECK(FxGuestGet() == 0xBBBB, "fx_guestlib TLS round trip");
    CHECK(FxGuest2Get() == 0xCCCC, "fx_guestlib2 TLS round trip");

    CHECK(FxGuestAdd(20) == 42, "recursive import chain (20 -> 40 -> 42)");
    CHECK(FxGuestDllMainCount() >= 1, "fx_guestlib DllMain ran");
    CHECK(FxGuest2DllMainCount() >= 1, "fx_guestlib2 DllMain ran");
    CHECK(FxGuestTlsCallbackCount() >= 1, "fx_guestlib TLS callback ran");
    CHECK(FxGuest2TlsCallbackCount() >= 1, "fx_guestlib2 TLS callback ran");
    CHECK(FxGuestCheckAddress() == 0,
          "companion address resolves to its own image base");

    h1 = GetModuleHandleA("fx_guestlib.dll");
    h2 = LoadLibraryA("fx_guestlib.dll");
    CHECK(h1 != NULL && h1 == h2, "LoadLibrary of a mapped companion returns its base");
    h3 = LoadLibraryA("fx_guestlib2.dll");
    CHECK(h3 != NULL, "LoadLibrary of the second companion returns its base");
    CHECK(GetModuleFileNameA(h1, path, sizeof path) > 0 &&
          strstr(path, "fx_guestlib.dll") != NULL,
          "GetModuleFileName names the companion");
    CHECK(GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                             GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                             (LPCSTR)(void*)GetProcAddress(h1, "FxGuestAdd"),
                             &h4) && h4 == h1,
          "GetModuleHandleEx(FROM_ADDRESS) resolves a companion export");

    printf("fx_companion: %d failure(s)\n", g_fail);
    return g_fail;
}
