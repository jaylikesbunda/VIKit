/* fx_tls_reloc -- TLS callbacks, __thread TLS data, and a rebase.
 *
 * EXPECTS: mapped, relocated, tls, crt_start, main_winmain reached; no first
 * failure.  Run with --base so base relocations are actually applied.
 */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);

static volatile LONG g_callback_count;
__thread int g_tls_value = 0x1000;

static void NTAPI tls_callback(PVOID module, DWORD reason, PVOID reserved)
{
    (void)module;
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        InterlockedIncrement((volatile LONG*)&g_callback_count);
        g_tls_value += 5;
    }
}

PIMAGE_TLS_CALLBACK g_tls_callback
    __attribute__((section(".CRT$XLB"), used)) = tls_callback;

int main(void)
{
    void* memory = XMemAlloc(4096, 0x05E50000ull);
    int allocated = memory != NULL;
    if (memory) XMemFree(memory, 0x05E50000ull);
    printf("fx_tls_reloc tls=%d callbacks=%ld allocated=%d\n",
           g_tls_value, (long)g_callback_count, allocated);
    return (allocated && g_tls_value == 0x1005 && g_callback_count == 1) ? 0 : 1;
}
