/* gdkabi_internal.h -- shared internals for the stub implementation. */
#ifndef GDKABI_INTERNAL_H
#define GDKABI_INTERNAL_H

#include "gdkabi/gdkabi.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(_WIN32)
#  include <windows.h>
#endif

/* Host module loading: LOAD_LIBRARY_SEARCH_SYSTEM32 only, so a file dropped
 * next to the test binary can never be picked up. */
void* gdkabi_host_load(const char* module_name);
void* gdkabi_host_symbol(void* module, const char* name);
void* gdkabi_host_symbol_ordinal(void* module, unsigned ordinal);
void  gdkabi_host_unload(void* module);

/* COM Release through vtable slot 2, without including the interface header. */
void gdkabi_com_release(void* object);

/* Simple spin lock used by the allocator bookkeeping. */
void gdkabi_lock(void);
void gdkabi_unlock(void);

#define GDKABI_NOT_IMPLEMENTED(what)                                          \
    do {                                                                      \
        gdkabi_log(1, "not implemented in this tier: " what);                 \
    } while (0)

#define GDKABI_REFUSE(what)                                                   \
    do {                                                                      \
        gdkabi_log(0, "REFUSED (platform boundary): " what);                  \
    } while (0)

#endif /* GDKABI_INTERNAL_H */
