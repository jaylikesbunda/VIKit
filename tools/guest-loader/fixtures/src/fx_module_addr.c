/* fx_module_addr -- address-to-module identity for a manually mapped image.
 *
 * The guest image is not in the OS loader's module list, so the loader must
 * answer these itself:
 *   - GetModuleHandleExA/W(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, &marker)
 *   - RtlPcToFileHeader(&marker) and for every frame of a real stack walk
 * A coherent answer is the mapped image base, not guest-loader.exe and not
 * NULL.  The fixture returns the number of failed checks (0 = pass).
 */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);
__declspec(dllimport) PVOID RtlPcToFileHeader(PVOID pc, PVOID* base);

extern IMAGE_DOS_HEADER __ImageBase;

static int g_fail;

#define CHECK(c, msg) do { if (!(c)) { g_fail++; printf("fx_module_addr: FAIL %s\n", msg); } \
                           else printf("fx_module_addr: ok   %s\n", msg); } while (0)

__declspec(noinline) static int marker_function(void)
{
    return 7;
}

__declspec(noinline) static int walk_stack(void)
{
    void* frames[48];
    USHORT count, i;
    int guest_frames = 0;
    count = CaptureStackBackTrace(0, 48, frames, NULL);
    for (i = 0; i < count; i++) {
        PVOID base = NULL;
        if (RtlPcToFileHeader(frames[i], &base) && base == (PVOID)&__ImageBase)
            guest_frames++;
    }
    return guest_frames;
}

int main(void)
{
    HMODULE h = NULL;
    PVOID base = NULL;
    void* memory;
    int guest_frames;

    memory = XMemAlloc(64, 0);
    if (memory) XMemFree(memory, 0);

    CHECK(GetModuleHandleA(NULL) == (HMODULE)&__ImageBase,
          "GetModuleHandleA(NULL) -> guest image");

    h = NULL;
    CHECK(GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                             (LPCSTR)(void*)&marker_function, &h) && h == (HMODULE)&__ImageBase,
          "GetModuleHandleExA(FROM_ADDRESS) -> guest image");

    h = NULL;
    CHECK(GetModuleHandleExA(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS |
                             GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                             (LPCSTR)(void*)&marker_function, &h) &&
          h == (HMODULE)&__ImageBase,
          "GetModuleHandleExA(FROM_ADDRESS|UNCHANGED_REFCOUNT) -> guest image");

    h = NULL;
    CHECK(GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                             (LPCWSTR)(void*)&marker_function, &h) &&
          h == (HMODULE)&__ImageBase,
          "GetModuleHandleExW(FROM_ADDRESS) -> guest image");

    base = (PVOID)(uintptr_t)1;
    CHECK(RtlPcToFileHeader((PVOID)&marker_function, &base) ==
          (PVOID)&__ImageBase && base == (PVOID)&__ImageBase,
          "RtlPcToFileHeader(guest PC) -> guest image");

    guest_frames = walk_stack();
    CHECK(guest_frames >= 1, "stack walk resolves at least one guest frame");
    printf("fx_module_addr: guest frames = %d\n", guest_frames);

    /* A host function must not be attributed to the guest image. */
    base = NULL;
    if (RtlPcToFileHeader((PVOID)&GetTickCount, &base))
        CHECK(base != (PVOID)&__ImageBase, "host PC is not attributed to the guest");

    printf("fx_module_addr: %d failure(s)\n", g_fail);
    return g_fail;
}
