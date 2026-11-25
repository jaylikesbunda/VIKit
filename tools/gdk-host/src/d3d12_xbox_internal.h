/* d3d12_xbox_internal.h -- private glue between d3d12_xs.c and d3d12_xbox.c. */
#ifndef GDKHOST_D3D12_XBOX_INTERNAL_H
#define GDKHOST_D3D12_XBOX_INTERNAL_H

#include <windows.h>

/* Export of the System32 d3d12.dll loaded by d3d12_xs.c (NULL if absent). */
void* gdkhost__d3d12_proc(const char* name);

/* Root-signature policy counters (d3d12_xs.c). */
extern volatile LONG64 gdkhost__rs_rejected;
extern volatile LONG64 gdkhost__rs_masked;
extern volatile LONG gdkhost__rs_last_flags;

#endif
