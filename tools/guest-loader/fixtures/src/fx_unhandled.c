/* fx_unhandled -- an unhandled access violation after reaching main.
 *
 * EXPECTS: exit 12, first_failure.kind = unhandled_exception with exception
 * 0xC0000005 and a guest address RVA; the report is written before the
 * process terminates.
 */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) void* XMemAlloc(size_t size, unsigned long long attributes);
__declspec(dllimport) void  XMemFree(void* p, unsigned long long attributes);

int main(void)
{
    void* memory = XMemAlloc(32, 0);
    if (memory) XMemFree(memory, 0);
    printf("fx_unhandled faulting now\n");
    fflush(stdout);
    *(volatile int*)0 = 1;
    return 0;
}
