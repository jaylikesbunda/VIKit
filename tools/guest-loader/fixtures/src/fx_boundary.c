/* fx_boundary -- calls a policy boundary (identity).
 *
 * EXPECTS: exit 10, first_failure.kind = boundary_reached at
 * XGameRuntime.dll!XUserAddAsync.  The loader must record the call and stop;
 * no identity code is implemented or emulated.
 */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) long XUserAddAsync(unsigned options, void** user);

int main(void)
{
    void* user = NULL;
    long hr = XUserAddAsync(0, &user);
    printf("fx_boundary returned 0x%08lX (should not print)\n",
           (unsigned long)hr);
    return 0;
}
