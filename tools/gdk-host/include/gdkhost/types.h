/* gdkhost/types.h -- base types for the gdk-host source-level host layer.
 *
 * gdk-host is a clean-room, source-level replacement for the Xbox system
 * surfaces that are absent from Windows:
 *
 *   xmem.dll         -> gdkhost/xmem.h         (VirtualAlloc/VirtualFree arena)
 *   d3d12_xs.dll     -> gdkhost/d3d12_xs.h     (forwards to d3d12.dll)
 *   XAudio2_9.dll#1  -> gdkhost/xaudio2_9.h    (forwards ordinal 1)
 *   XGameRuntime.dll -> gdkhost/xgameruntime.h (non-boundary plumbing and
 *                                               local-directory mounts)
 *
 * It is NOT a binary compatibility shim and must not be shipped as a
 * replacement xmem.dll / d3d12_xs.dll for a prebuilt retail process.  The
 * intended use is relinking clean-room reimplemented code.  No ERA, licence,
 * entitlement or Store control is implemented here; those remain refused by
 * the gdk-abi boundary layer.
 */
#ifndef GDKHOST_TYPES_H
#define GDKHOST_TYPES_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* linkage                                                            */
/* ------------------------------------------------------------------ */
#if defined(_WIN32)
#  if defined(GDKHOST_BUILD_DLL)
#    define GDKHOST_API __declspec(dllexport)
#  elif defined(GDKHOST_USE_DLL)
#    define GDKHOST_API __declspec(dllimport)
#  else
#    define GDKHOST_API
#  endif
#  if defined(_M_IX86) || defined(__i386__)
#    define GDKHOST_CALL __stdcall
#  else
#    define GDKHOST_CALL
#  endif
#else
#  define GDKHOST_API
#  define GDKHOST_CALL
#endif

/* ------------------------------------------------------------------ */
/* scalar types                                                       */
/* ------------------------------------------------------------------ */
typedef int32_t   gdkhost_hresult;
typedef int32_t   gdkhost_bool;
typedef uint32_t  gdkhost_u32;
typedef uint64_t  gdkhost_u64;
typedef size_t    gdkhost_size;
typedef void*     gdkhost_handle;

#define GDKHOST_TRUE  ((gdkhost_bool)1)
#define GDKHOST_FALSE ((gdkhost_bool)0)

/* Layout-identical to Windows GUID (16 bytes, 4-byte aligned). */
typedef struct gdkhost_guid {
    uint32_t data1;
    uint16_t data2;
    uint16_t data3;
    uint8_t  data4[8];
} gdkhost_guid;

/* ------------------------------------------------------------------ */
/* result codes                                                       */
/* ------------------------------------------------------------------ */
#define GDKHOST_S_OK              ((gdkhost_hresult)0x00000000)
#define GDKHOST_S_FALSE           ((gdkhost_hresult)0x00000001)
#define GDKHOST_E_NOTIMPL         ((gdkhost_hresult)0x80004001)
#define GDKHOST_E_NOINTERFACE     ((gdkhost_hresult)0x80004002)
#define GDKHOST_E_POINTER         ((gdkhost_hresult)0x80004003)
#define GDKHOST_E_FAIL            ((gdkhost_hresult)0x80004005)
#define GDKHOST_E_OUTOFMEMORY     ((gdkhost_hresult)0x8007000E)
#define GDKHOST_E_INVALIDARG      ((gdkhost_hresult)0x80070057)
#define GDKHOST_E_HOST_MISSING    ((gdkhost_hresult)0x8007007E) /* ERROR_MOD_NOT_FOUND */
#define GDKHOST_E_PROC_MISSING    ((gdkhost_hresult)0x8007007F) /* ERROR_PROC_NOT_FOUND */
#define GDKHOST_E_UNEXPECTED      ((gdkhost_hresult)0x8000FFFF) /* E_UNEXPECTED */

#define GDKHOST_SUCCEEDED(hr)     ((hr) >= 0)
#define GDKHOST_FAILED(hr)        ((hr) < 0)

/* ------------------------------------------------------------------ */
/* diagnostics                                                        */
/* ------------------------------------------------------------------ */
/* level: 0=error 1=warn 2=info 3=trace */
typedef void (GDKHOST_CALL *gdkhost_log_fn)(int level, const char* message);

GDKHOST_API void GDKHOST_CALL gdkhost_set_log(gdkhost_log_fn fn);
GDKHOST_API void GDKHOST_CALL gdkhost_log(int level, const char* message);

/* Layer version, "major.minor.patch". */
GDKHOST_API const char* GDKHOST_CALL gdkhost_version(void);

/* Build-time backend switch.  The host library defaults to 1: forwarding to
 * d3d12.dll / XAudio2_9.dll is the whole point of the d3d12_xs and XAudio2
 * parts.  Set GDKHOST_ENABLE_HOST_BACKENDS=0 to make every forward return
 * GDKHOST_E_NOTIMPL without loading a module (useful for hermetic builds). */
#ifndef GDKHOST_ENABLE_HOST_BACKENDS
#define GDKHOST_ENABLE_HOST_BACKENDS 1
#endif

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_TYPES_H */
