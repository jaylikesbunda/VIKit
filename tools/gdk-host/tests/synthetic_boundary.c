/* synthetic_boundary.c -- import fixture proving the checker keeps
 * XGameRuntime identity controls BLOCKED even when a gdk-host overlay is
 * active.
 *
 * This DLL is never loaded or executed.  XUserAddAsync is classified as a
 * platform-boundary API in tools/gdk-abi/maps/gdk-abi.json.
 */
#include <stddef.h>

__declspec(dllimport) long __cdecl XUserAddAsync(unsigned options,
                                                 void* async_block);

/* No CRT: the fixture only needs an import table and a valid PE header. */
__declspec(dllexport) int synthetic_entry(void* module, unsigned long reason,
                                          void* reserved)
{
    (void)module; (void)reason; (void)reserved;
    return 1;
}

__declspec(dllexport) long synthetic_boundary_probe(void)
{
    return XUserAddAsync(0, NULL);
}
