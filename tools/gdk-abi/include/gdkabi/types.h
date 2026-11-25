/* gdkabi/types.h -- base types for the GDK/ERA recompilation stub layer.
 *
 * These headers describe a SOURCE-LEVEL replacement seam for a clean-room
 * reimplementation of the Xbox/Scarlett platform layer.  They are NOT a binary
 * compatibility layer: do not use them to patch, hook or re-import the retail
 * executable.
 *
 * Design rules:
 *   - no dependency on windows.h in public headers (compiles anywhere),
 *   - no struct is declared unless its layout is either public and stable or
 *     explicitly marked GUESS/UNRECOVERED,
 *   - every boundary API returns a failure code and never fake success.
 */
#ifndef GDKABI_TYPES_H
#define GDKABI_TYPES_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* build configuration                                                */
/* ------------------------------------------------------------------ */
/* Default: do NOT touch real GPU/audio devices.  The stub layer then
 * reports E_NOTIMPL for anything that would need a live device, which keeps
 * tests benign and hermetic.  Opt in for a real port. */
#ifndef GDKABI_ENABLE_HOST_BACKENDS
#define GDKABI_ENABLE_HOST_BACKENDS 0
#endif

/* Second tier: declarations whose argument shape could not be recovered from
 * the available artifacts.  Off by default so nobody links a guessed ABI by
 * accident. */
#ifndef GDKABI_ENABLE_UNRECOVERED
#define GDKABI_ENABLE_UNRECOVERED 0
#endif

#ifndef GDKABI_ENABLE_DIAGNOSTICS
#define GDKABI_ENABLE_DIAGNOSTICS 0
#endif

#if defined(_WIN32)
#  if defined(GDKABI_BUILD)
#    define GDKABI_API __declspec(dllexport)
#  elif defined(GDKABI_IMPORT)
#    define GDKABI_API __declspec(dllimport)
#  else
#    define GDKABI_API
#  endif
#  if defined(_M_IX86) || defined(__i386__)
#    define GDKABI_CALL __stdcall
#  else
#    define GDKABI_CALL
#  endif
#else
#  define GDKABI_API
#  define GDKABI_CALL
#endif

/* ------------------------------------------------------------------ */
/* scalar types                                                       */
/* ------------------------------------------------------------------ */
/* HRESULT is a 32-bit signed integer on every supported target. */
typedef int32_t  gdkabi_hresult;
typedef int32_t  gdkabi_bool;
typedef uint32_t gdkabi_u32;
typedef uint64_t gdkabi_u64;
typedef size_t   gdkabi_size;

/* Layout-identical to Windows GUID (16 bytes, 4-byte aligned). */
typedef struct gdkabi_guid {
    uint32_t data1;
    uint16_t data2;
    uint16_t data3;
    uint8_t  data4[8];
} gdkabi_guid;

/* ------------------------------------------------------------------ */
/* result codes                                                       */
/* ------------------------------------------------------------------ */
#define GDKABI_S_OK              ((gdkabi_hresult)0x00000000)
#define GDKABI_S_FALSE           ((gdkabi_hresult)0x00000001)
#define GDKABI_E_NOTIMPL         ((gdkabi_hresult)0x80004001)
#define GDKABI_E_NOINTERFACE     ((gdkabi_hresult)0x80004002)
#define GDKABI_E_POINTER         ((gdkabi_hresult)0x80004003)
#define GDKABI_E_FAIL            ((gdkabi_hresult)0x80004005)
#define GDKABI_E_OUTOFMEMORY     ((gdkabi_hresult)0x8007000E)
#define GDKABI_E_INVALIDARG      ((gdkabi_hresult)0x80070057)

/* Boundary verdict: the call is a licensing / entitlement / DRM / platform
 * launch control.  It always fails closed.  Value is E_ACCESSDENIED. */
#define GDKABI_E_BOUNDARY        ((gdkabi_hresult)0x80070005)
#define GDKABI_E_REFUSED         GDKABI_E_BOUNDARY

#define GDKABI_SUCCEEDED(hr)     ((hr) >= 0)
#define GDKABI_FAILED(hr)        ((hr) < 0)

/* ------------------------------------------------------------------ */
/* diagnostics                                                        */
/* ------------------------------------------------------------------ */
typedef void (GDKABI_CALL *gdkabi_log_fn)(int level, const char* message);

/* level: 0=error 1=warn 2=info 3=trace */
GDKABI_API void GDKABI_CALL gdkabi_set_log(gdkabi_log_fn fn);
GDKABI_API void GDKABI_CALL gdkabi_log(int level, const char* message);

/* Layer version, "major.minor.patch". */
GDKABI_API const char* GDKABI_CALL gdkabi_version(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_TYPES_H */
