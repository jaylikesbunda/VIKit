/* fx_deny_network.c -- --deny-network fixture.
 *
 * A dynamic winhttp.dll load first (must be refused under --deny-network),
 * then a static ws2_32.dll!WSAStartup call, which must stop the run with a
 * named boundary.  Nothing here touches the network: under the expected
 * policy WSAStartup is never reached.
 */
#include <winsock2.h>
#include <windows.h>
#include <stdio.h>

int main(void)
{
    WSADATA data;
    HMODULE http = LoadLibraryA("winhttp.dll");
    printf("fx_deny_network: winhttp.dll dynamic load -> %p (error %lu)\n",
           (void*)http, (unsigned long)GetLastError());
    if (http) return 3; /* the policy failed */
    return WSAStartup(MAKEWORD(2, 2), &data) == 0 ? 0 : 1;
}
