/* fx_badcomp -- fail-closed companion mapping.
 *
 * fx_badlib.dll exists beside the guest but is not a PE.  The loader must
 * refuse to map it, name the refusal, and leave the import as an unbound
 * trap: the call stops the run with exit 11 rather than falling back to the
 * OS loader.
 */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) int FxBad(int value);

int main(void)
{
    int result = FxBad(3);
    printf("fx_badcomp returned %d (should not print)\n", result);
    return 0;
}
