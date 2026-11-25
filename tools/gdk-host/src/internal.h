/* internal.h -- private helpers shared by the gdk-host implementation. */
#ifndef GDKHOST_INTERNAL_H
#define GDKHOST_INTERNAL_H

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif

#include <windows.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#include "gdkhost/gdkhost.h"

#if defined(_MSC_VER)
#  define GDKHOST_THREADLOCAL __declspec(thread)
#else
#  define GDKHOST_THREADLOCAL _Thread_local
#endif

#define GDKHOST_COUNTOF(a) (sizeof(a) / sizeof((a)[0]))

/* Load a module from %SystemRoot%\System32 only.  Never searches the
 * application directory, the current directory or PATH, so a file beside the
 * host executable cannot hijack d3d12.dll / XAudio2_9.dll.  The module stays
 * loaded for the process lifetime. */
void* gdkhost__valloc40(SIZE_T size, ULONG type, ULONG prot, SIZE_T align);
void* gdkhost__load_system(const wchar_t* module_name);

/* GetProcAddress wrappers.  Return NULL without crashing on a NULL module. */
void* gdkhost__symbol(void* module, const char* name);
void* gdkhost__symbol_ordinal(void* module, unsigned ordinal);

/* Numeric string for diagnostics; never NULL. */
const char* gdkhost__hr_text(gdkhost_hresult hr, char* buffer, size_t size);

/* Copy at most capacity-1 bytes of a caller-supplied C string into dst.
 *
 * Some hosted entry points have an unrecovered signature (XErrorReport and
 * the XGameEvent / XGameTelemetry wildcard families): the host cannot prove
 * that an argument really is a readable NUL-terminated string.  This helper
 * walks the source one page at a time with VirtualQuery() and stops at the
 * first page that is not committed/readable, so a wrong-typed argument can
 * never fault the host and can never be read past the caller's buffer.
 *
 * Returns dst, always NUL-terminated.  A NULL or unreadable source yields
 * fallback (or "" when fallback is NULL). */
const char* gdkhost__safe_string(const char* src, char* dst, size_t capacity,
                                 const char* fallback);

/* 1 when [address, address+size) lies in committed, readable memory.  Used to
 * validate an in-parameter before the host reads through it. */
int gdkhost__readable_range(const void* address, size_t size);

/* 1 when [address, address+size) lies in committed, writable memory (never a
 * guard page).  Used to validate an out-parameter before the host writes
 * through it. */
int gdkhost__writable_range(const void* address, size_t size);

#endif /* GDKHOST_INTERNAL_H */
