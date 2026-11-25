/* fx_unbound -- calls an uncatalogued import.
 *
 * EXPECTS: exit 11, first_failure.kind = unbound_import at
 * mystery_vendor_runtime.dll!MysteryInitialize, with a caller RVA and args.
 */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) int MysteryInitialize(int mode);

int main(void)
{
    int result = MysteryInitialize(7);
    printf("fx_unbound returned %d (should not print)\n", result);
    return 0;
}
