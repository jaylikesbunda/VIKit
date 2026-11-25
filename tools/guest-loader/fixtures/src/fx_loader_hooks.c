/* fx_loader_hooks.c -- loader-hook fixture.
 *
 * Exercises, through the loader's own hooks:
 *   - LoadLibraryExA("xgameruntime.dll") -> gdk-host provider token, never the
 *     PC Gaming Services runtime in System32;
 *   - GetProcAddress(InitializeApiImpl / QueryApiImpl) and one XTaskQueue
 *     round trip (create, submit, dispatch, close) through the provider object;
 *   - an unserved provider name -> NULL + ERROR_PROC_NOT_FOUND;
 *   - LoadLibraryA("xmem.dll") and a console module with a path -> refused;
 *   - a dynamic GetProcAddress(kernel32, "LoadLibraryA") still lands on the hook;
 *   - GetModuleHandleA(NULL) / GetModuleFileNameA(NULL) name the guest;
 *   - the d3d12_xs.dll!IID_ID3D12Device DATA import holds the right GUID.
 * The guest returns the number of failed checks (0 = pass).
 */
#include <windows.h>
#include <stdio.h>
#include <string.h>
#include <stdint.h>
#include <stdbool.h>

__declspec(dllimport) extern const unsigned char IID_ID3D12Device[16];
extern IMAGE_DOS_HEADER __ImageBase;

static int g_fail;
#define CHECK(c, msg) do { if (!(c)) { g_fail++; printf("fx_loader_hooks: FAIL %s\n", msg); } \
                           else printf("fx_loader_hooks: ok   %s\n", msg); } while (0)

typedef HRESULT (*fn_init)(uint64_t, uint64_t);
typedef HRESULT (*fn_query)(const GUID*, const GUID*, void**);
typedef HRESULT (*fn_create)(void*, uint32_t, uint32_t, void**);
typedef HRESULT (*fn_submit)(void*, void*, uint32_t, void*, void (*)(void*, bool));
typedef bool (*fn_dispatch)(void*, void*, uint32_t, uint32_t);
typedef void (*fn_close)(void*, void*);
typedef HMODULE (WINAPI* fn_loadlib)(LPCSTR);

static volatile int g_callback_ran;
static void task_callback(void* context, bool canceled)
{
    if (!canceled && context == (void*)0x1234) g_callback_ran++;
}

int main(void)
{
    static const GUID iface = { 0x073B7DCB, 0x1FCF, 0x4030,
                                { 0x94, 0xBE, 0xE3, 0xC9, 0xEB, 0x62, 0x34, 0x28 } };
    static const unsigned char want_iid[16] = { 0xf1, 0x19, 0x98, 0x18, 0xb6, 0x1d, 0x57, 0x4b,
                                                0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7 };
    HMODULE rt;
    char path[MAX_PATH];

    rt = LoadLibraryExA("xgameruntime.dll", NULL, 0x800 /* SEARCH_SYSTEM32 */);
    CHECK(rt != NULL, "LoadLibraryExA(xgameruntime.dll) -> provider token");
    if (rt) {
        fn_init init = (fn_init)(void*)GetProcAddress(rt, "InitializeApiImpl");
        fn_query query = (fn_query)(void*)GetProcAddress(rt, "QueryApiImpl");
        void* obj = NULL;
        CHECK(init && query, "InitializeApiImpl / QueryApiImpl resolved");
        if (init) CHECK(init(0x4A61, 0x2712) == S_OK, "InitializeApiImpl(0x4A61, 0x2712) -> S_OK");
        if (query && query(&iface, &iface, &obj) == S_OK && obj) {
            void** vt = *(void***)obj;
            void* queue = NULL;
            CHECK(((fn_create)vt[12])(obj, 0 /* manual */, 0, &queue) == S_OK && queue,
                  "XTaskQueueCreate (slot 12) through the provider");
            if (queue) {
                CHECK(((fn_submit)vt[18])(obj, queue, 0, (void*)0x1234, task_callback) == S_OK,
                      "XTaskQueueSubmitCallback (slot 18)");
                CHECK(((fn_dispatch)vt[16])(obj, queue, 0, 0) && g_callback_ran == 1,
                      "XTaskQueueDispatch (slot 16) ran the callback");
                ((fn_close)vt[17])(obj, queue);
            }
        } else {
            CHECK(0, "QueryApiImpl served the XTaskQueue interface");
        }
        SetLastError(0);
        CHECK(GetProcAddress(rt, "XUserAddAsync") == NULL &&
              GetLastError() == ERROR_PROC_NOT_FOUND, "unserved provider name -> ERROR_PROC_NOT_FOUND");
        CHECK(GetModuleHandleA("XGameRuntime.DLL") == rt, "GetModuleHandle(xgameruntime) -> token");
        CHECK(FreeLibrary(rt), "FreeLibrary(token)");
    }

    SetLastError(0);
    CHECK(LoadLibraryA("xmem.dll") == NULL && GetLastError() == ERROR_MOD_NOT_FOUND,
          "LoadLibraryA(xmem.dll) refused (console-only)");
    CHECK(LoadLibraryW(L"D3D12_XS") == NULL, "LoadLibraryW(D3D12_XS) refused");
    CHECK(LoadLibraryA("C:\\not-system\\fx_payload.dll") == NULL,
          "a DLL outside System32 is refused");
    {
        fn_loadlib dyn = (fn_loadlib)(void*)GetProcAddress(GetModuleHandleA("kernel32.dll"),
                                                           "LoadLibraryA");
        SetLastError(0);
        CHECK(dyn && dyn("xg_xs.dll") == NULL && GetLastError() == ERROR_MOD_NOT_FOUND,
              "dynamic GetProcAddress(kernel32, LoadLibraryA) still hooked");
    }
    CHECK(LoadLibraryA("version.dll") != NULL, "host module passes through (System32)");

    CHECK(GetModuleHandleA(NULL) == (HMODULE)&__ImageBase, "GetModuleHandleA(NULL) -> guest image");
    CHECK(GetModuleFileNameA(NULL, path, sizeof path) > 0 && strstr(path, "fx_loader_hooks.exe"),
          "GetModuleFileNameA(NULL) names the guest");

    CHECK(memcmp(IID_ID3D12Device, want_iid, 16) == 0,
          "DATA import d3d12_xs.dll!IID_ID3D12Device = {189819f1-...-1821339b85f7}");

    printf("fx_loader_hooks: %d failure(s)\n", g_fail);
    return g_fail;
}
