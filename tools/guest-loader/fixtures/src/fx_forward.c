/* fx_forward -- a forwarded export resolved by the loader.
 *
 * fx_forwarder.dll!FxForwarded is a forwarder to fx_forward_target.FxActual.
 * Run with --bind fx_forwarder.dll=<bin>\fx_forwarder.dll.
 *
 * EXPECTS: no first failure and bindings[].forwarded = true for FxForwarded.
 */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) int FxForwarded(int value);
__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);

int main(void)
{
    void* memory = XMemAlloc(32, 0);
    int value = FxForwarded(7);
    if (memory) XMemFree(memory, 0);
    printf("fx_forward value=%d\n", value);
    return value == 27 ? 0 : 1;
}
