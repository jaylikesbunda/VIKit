/* gdkhost/xaudio2_9.h -- clean-room ordinal-1 forwarder for XAudio2_9.dll.
 *
 * The package's Bink2Scarlett.dll imports XAudio2_9.dll by ORDINAL 1, not by
 * name.  Export-table inspection of the Windows 11 26H2 system module
 * (read-only pefile parse; tools/gdk-host/tests/probe_exports.py) shows:
 *
 *     1  XAudio2Create          <- the import Bink binds to
 *     2  CreateAudioReverb
 *     3  CreateAudioVolumeMeter
 *     4  CreateFX
 *     5  X3DAudioCalculate
 *     6  X3DAudioInitialize
 *     7  CreateAudioReverbV2_8
 *     8  XAudio2CreateV2_9      (same RVA as ordinal 1)
 *     9  XAudio2CreateWithVersionInfo
 *    10  XAudio2CreateWithSharedContexts
 *
 * So the gap is exactly "ordinal 1 == XAudio2Create on this host".  The
 * forwarder below resolves the ordinal with GetProcAddress(h, MAKEINTRESOURCE(1))
 * and verifies it against the named export before reporting success.
 *
 * A static library cannot satisfy an import-by-ordinal in an already-built
 * PE.  The forwarder is for recompiled code; a prebuilt retail consumer would
 * need a loader-level ordinal forwarder, which is out of scope and would be a
 * binary shim.  See extract/gdk-host.md.
 */
#ifndef GDKHOST_XAUDIO2_9_H
#define GDKHOST_XAUDIO2_9_H

#include "types.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct gdkhost_IXAudio2 gdkhost_IXAudio2;

#define GDKHOST_XAUDIO2_DEFAULT_PROCESSOR 0xFFFFFFFFu
#define GDKHOST_XAUDIO2_ANY_PROCESSOR     0xFFFFFFFFu

/* Public XAudio2Create flags.  Console-only bits are not declared. */
#define GDKHOST_XAUDIO2_FLAG_DEBUG_ENGINE 0x00000001u

typedef struct gdkhost_xaudio2_info {
    uint32_t struct_size;
    uint32_t version;
    uint32_t module_loaded;
    uint32_t ordinal1_resolved;
    uint32_t named_create_resolved;
    uint32_t ordinal1_matches_named;
    const char* ordinal1_name;   /* static string, never freed */
} gdkhost_xaudio2_info;

#define GDKHOST_XAUDIO2_INFO_VERSION 1u

/* 1 when XAudio2_9.dll loaded and ordinal 1 resolved. */
GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xaudio2_available(void);

/* Fill *info with the export probe.  Returns S_OK / E_POINTER / E_INVALIDARG. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_get_info(
    gdkhost_xaudio2_info* info);

/* Resolve ordinal 1 without creating an engine.  NULL when unavailable.
 * This is the pointer a recompiled import-by-ordinal consumer should use. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xaudio2_resolve_ordinal1(void);

/* Resolve a named export (case-sensitive, ASCII) for verification or for
 * other XAudio2 entry points.  NULL when unavailable. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xaudio2_resolve_named(const char* name);

/* Forward to ordinal 1, which must be XAudio2Create.  *out is set to NULL on
 * failure.  No audio device is created by gdkhost_selftest / hosttest unless
 * --audio-create is passed. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_create(
    gdkhost_IXAudio2** out, uint32_t flags, uint32_t processor);

/* Release an IXAudio2 through vtable slot 2; NULL-safe. */
GDKHOST_API void GDKHOST_CALL gdkhost_xaudio2_release(gdkhost_IXAudio2* engine);

/* Optional named alias for relinked code.  It does NOT satisfy a prebuilt
 * PE that imports XAudio2_9!#1; the ordinal resolver above is the host-side
 * proof of the mapping. */
#if defined(GDKHOST_ENABLE_GDK_NAMES) && GDKHOST_ENABLE_GDK_NAMES
long GDKHOST_CALL XAudio2Create(gdkhost_IXAudio2** out, uint32_t flags,
                               uint32_t processor);
#endif

/* ================================================================== */
/* Console source formats (XMA2 / ADPCM) behind CreateSourceVoice      */
/* ================================================================== */
/* The PC XAudio2 engine rejects WAVE_FORMAT_XMA2 with
 * XAUDIO2_E_INVALID_CALL.  A port that sees a console format must decode it
 * to PCM first.  tools/audio-voice already does that for AWC streams; this
 * seam lets a port register that decoder and get a real PCM source voice
 * instead of a fatal assert.
 *
 * The decoder contract is deliberately small and matches audio-voice's
 * av_decode_stream output: signed 16-bit little-endian interleaved PCM.
 */
#define GDKHOST_WAVE_FORMAT_PCM        0x0001u
#define GDKHOST_WAVE_FORMAT_ADPCM      0x0002u
#define GDKHOST_WAVE_FORMAT_IEEE_FLOAT 0x0003u
#define GDKHOST_WAVE_FORMAT_EXTENSIBLE 0xFFFEu
#define GDKHOST_WAVE_FORMAT_XMA2       0x0166u

/* Layout-identical to WAVEFORMATEX plus the extension bytes.  Public headers
 * avoid windows.h, so this is the host spelling of the same structure. */
typedef struct gdkhost_wave_format {
    uint16_t format_tag;
    uint16_t channels;
    uint32_t samples_per_sec;
    uint32_t avg_bytes_per_sec;
    uint16_t block_align;
    uint16_t bits_per_sample;
    uint16_t cb_size;
    uint16_t reserved;
    const uint8_t* extra;      /* cb_size bytes, may be NULL */
    uint32_t extra_size;
} gdkhost_wave_format;

typedef struct gdkhost_console_audio_info {
    uint32_t codec;            /* WAVE_FORMAT_XMA2 / WAVE_FORMAT_ADPCM */
    uint32_t sample_rate;      /* PCM output rate */
    uint16_t channels;         /* PCM output channels */
    uint16_t bits_per_sample;  /* 16 */
    uint32_t bytes_per_frame;  /* channels * bits / 8 */
} gdkhost_console_audio_info;

/* Probe: describe the PCM output for a console source format.  Must not
 * read the payload. */
typedef gdkhost_hresult (GDKHOST_CALL* gdkhost_console_probe_fn)(
    const gdkhost_wave_format* format, gdkhost_console_audio_info* info,
    void* user);

/* Decode one encoded block into signed 16-bit PCM.  `pcm_capacity` is bytes.
 * Sets *pcm_size to the bytes written. */
typedef gdkhost_hresult (GDKHOST_CALL* gdkhost_console_decode_fn)(
    const gdkhost_wave_format* format, const void* encoded,
    uint32_t encoded_size, void* pcm, uint32_t pcm_capacity,
    uint32_t* pcm_size, void* user);

typedef struct gdkhost_console_decoder {
    gdkhost_console_probe_fn probe;
    gdkhost_console_decode_fn decode;
    void* user;
} gdkhost_console_decoder;

/* GDKHOST_E_CONSOLE_FORMAT (ERROR_NOT_SUPPORTED): a console format was seen
 * but no decoder is registered.  Never calls the PC engine with XMA2. */
#define GDKHOST_E_CONSOLE_FORMAT ((gdkhost_hresult)0x80070032)

/* Register (or clear, with NULL) the process-wide console decoder.  This is
 * how a port plugs tools/audio-voice in: its probe reports the decoded PCM
 * format and its decode calls av_decode_stream into an s16 buffer. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_set_console_decoder(
    const gdkhost_console_decoder* decoder);

GDKHOST_API gdkhost_bool GDKHOST_CALL gdkhost_xaudio2_is_console_format(
    const gdkhost_wave_format* format);

GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_probe_console_format(
    const gdkhost_wave_format* format, gdkhost_console_audio_info* info);

/* Forward a PCM/float/extensible format to the real engine.  A console
 * format returns GDKHOST_E_CONSOLE_FORMAT instead of reaching the engine. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_create_source_voice(
    gdkhost_IXAudio2* engine, void** source_voice,
    const gdkhost_wave_format* format, uint32_t flags, float max_frequency_ratio,
    void* callback, const void* sends, const void* effects);

typedef struct gdkhost_console_voice gdkhost_console_voice;

/* Create a real PCM source voice for a console format using the registered
 * decoder's probe.  The wrapper owns the voice. */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_create_console_voice(
    gdkhost_IXAudio2* engine, gdkhost_console_voice** out,
    const gdkhost_wave_format* format, uint32_t flags, float max_frequency_ratio,
    void* callback, const void* sends, const void* effects);

/* Decode one encoded block to malloc'd s16 PCM (caller frees *pcm). */
GDKHOST_API gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_console_voice_decode(
    gdkhost_console_voice* voice, const void* encoded, uint32_t encoded_size,
    void** pcm, uint32_t* pcm_size);

/* The real IXAudio2SourceVoice*, so the port can submit the decoded PCM with
 * its normal XAudio2 calls. */
GDKHOST_API void* GDKHOST_CALL gdkhost_xaudio2_console_voice_source(
    gdkhost_console_voice* voice);
GDKHOST_API gdkhost_hresult GDKHOST_CALL
gdkhost_xaudio2_console_voice_info(gdkhost_console_voice* voice,
                                   gdkhost_console_audio_info* info);
/* Destroy the real voice (vtable slot 21) and the wrapper. */
GDKHOST_API void GDKHOST_CALL gdkhost_xaudio2_console_voice_destroy(
    gdkhost_console_voice* voice);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* GDKHOST_XAUDIO2_9_H */
