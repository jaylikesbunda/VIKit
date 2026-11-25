/* devicex_bridge.c -- compiles tools/devicex-proxy/src/devicex_proxy.c
 * unmodified into gdk-host (needs -I tools/devicex-proxy/include).
 * The proxy is used by d3d12_xbox.c (D3D12XboxCreateDevice stand-in). */
#include "../../devicex-proxy/src/devicex_proxy.c"
