/* fx_abi_gate -- a hosted import whose ABI is not proven exact.
 *
 * Every real hosted entry in maps/hosted.json is now either abi="exact" or a
 * REFUSED refusal stub, so the ABI gate has no real symbol left to stop at.
 * This fixture imports the synthetic control gdk-selftest.dll!AbiGateProbe,
 * whose map record deliberately declares abi="source".  It is the negative
 * control for the gate; no console module and no observed PE names it.
 *
 * EXPECTS without --allow-source-abi: exit 11, first_failure.kind =
 * abi_refused at gdk-selftest.dll!AbiGateProbe, and the import is recorded as
 * abi_refused with abi="source".  With --allow-source-abi (fixture only) the
 * same call is hosted and the guest returns 0.
 */
#include <windows.h>
#include <stdio.h>

__declspec(dllimport) long AbiGateProbe(void);

int main(void)
{
    long hr;
    hr = AbiGateProbe();
    printf("fx_abi_gate: AbiGateProbe -> 0x%08lX (this line means the ABI gate "
           "was open)\n", (unsigned long)hr);
    return hr == 0 ? 0 : 1;
}
