/* gdkabi/bink2.h -- Bink2 seam (licensed middleware).
 *
 * Bink2 is proprietary RAD Game Tools middleware.  There is no lawful
 * reimplementation of its codec, and its public API is defined by RAD's
 * licensed bink.h.  This layer therefore does NOT reproduce RAD's prototypes.
 *
 * Instead it defines the port's own provider seam:
 *
 *   - a port that licenses Bink2 for PC installs a provider backed by RAD's
 *     SDK, or
 *   - a port that does not license it installs nothing, and the engine's video
 *     path degrades to "video unavailable" (documented feature loss).
 *
 * Shipping the Scarlett build of Bink2 on PC is not an option: it imports
 * xmem.dll and XAudio2_9.dll by ordinal and is compiled for the Xbox ABI.
 */
#ifndef GDKABI_BINK2_H
#define GDKABI_BINK2_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct gdkabi_bink_movie gdkabi_bink_movie;

typedef struct gdkabi_bink_provider {
    /* Human-readable provider identity, e.g. "RAD Bink2 PC 2024". */
    const char* name;

    gdkabi_hresult (GDKABI_CALL *open)(const char* path, gdkabi_bink_movie** out);
    void           (GDKABI_CALL *close)(gdkabi_bink_movie* movie);

    /* Decode one frame; returns S_FALSE when the movie has ended. */
    gdkabi_hresult (GDKABI_CALL *decode)(gdkabi_bink_movie* movie);

    /* Copy the current frame into an RGBA8 buffer. */
    gdkabi_hresult (GDKABI_CALL *copy_frame)(gdkabi_bink_movie* movie,
                                             void* dst, uint32_t dst_pitch,
                                             uint32_t width, uint32_t height);

    /* Audio: the provider owns the XAudio2 wiring. */
    gdkabi_hresult (GDKABI_CALL *set_volume)(gdkabi_bink_movie* movie, float volume);
} gdkabi_bink_provider;

GDKABI_API gdkabi_hresult GDKABI_CALL gdkabi_bink_install(
    const gdkabi_bink_provider* provider);

/* 1 when a provider is installed; 0 means "video unavailable" (not an error). */
GDKABI_API gdkabi_bool GDKABI_CALL gdkabi_bink_available(void);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKABI_BINK2_H */
