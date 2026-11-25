/* gdkabi/xaudio2_9.h -- XAudio2_9.dll replacement surface.
 *
 * Bink2Scarlett.dll imports XAudio2_9.dll by ORDINAL 1.  On both console and
 * PC, ordinal 1 is XAudio2Create (verified on Windows 11 26H2:
 * XAudio2Create, CreateAudioReverb, CreateAudioVolumeMeter, CreateFX, ...).
 *
 * A name-only shim therefore does not satisfy Bink.  The port must either:
 *   a) link the host XAudio2_9.dll and forward ordinal 1, or
 *   b) replace the audio backend entirely (Bink can run muted / with an
 *      external mixer).
 *
 * The IXAudio2 vtable is identical between the PC and console builds of the
 * 2.9 engine; only device enumeration and some creation flags differ.
 */
#ifndef GDKABI_XAUDIO2_9_H
#define GDKABI_XAUDIO2_9_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct gdkabi_IXAudio2 gdkabi_IXAudio2;

#define GDKABI_XAUDIO2_DEFAULT_PROCESSOR 0xFFFFFFFFu
#define GDKABI_XAUDIO2_ANY_PROCESSOR     0xFFFFFFFFu

/* Flags (public XAudio2 values; console-specific bits are not declared). */
#define GDKABI_XAUDIO2_FLAG_DEBUG_ENGINE 0x00000001u

/* 1 when a host XAudio2_9.dll with ordinal 1 resolved. */
GDKABI_API gdkabi_bool GDKABI_CALL gdkabi_xaudio2_available(void);

/* Forward to XAudio2_9.dll ordinal 1 (XAudio2Create). */
GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_xaudio2_create(
    gdkabi_IXAudio2** out, uint32_t flags, uint32_t processor);

/* Resolve XAudio2_9.dll!#1 without creating anything; NULL when unavailable.
 * Exposed for import-by-ordinal consumers such as Bink2. */
GDKABI_API void* GDKABI_CALL gdkabi_xaudio2_resolve_ordinal1(void);

/* Release an IXAudio2 through its vtable (slot 2) without including xaudio2.h. */
GDKABI_API void GDKABI_CALL gdkabi_xaudio2_release(gdkabi_IXAudio2* engine);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_XAUDIO2_9_H */
