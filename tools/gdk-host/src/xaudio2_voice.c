/* xaudio2_voice.c -- console source formats decoded behind CreateSourceVoice.
 *
 * The PC XAudio2 2.9 engine rejects WAVE_FORMAT_XMA2 with
 * XAUDIO2_E_INVALID_CALL (0x88960001).  A title that only checks for failure
 * can fatal-assert on that.  This module does not call the engine with a
 * console format: it asks a registered decoder (tools/audio-voice is the
 * intended implementation) for the PCM output format, creates a real PCM
 * source voice, and exposes a decode call that returns s16 PCM for the port
 * to submit normally.
 *
 * A raw call to the engine's CreateSourceVoice slot cannot be intercepted
 * without a binary shim; the port must route console formats through
 * gdkhost_xaudio2_create_source_voice/create_console_voice.
 */
#include "internal.h"
#include "gdkhost/xaudio2_9.h"

#include <mmreg.h>
#include <stdlib.h>

#define CONSOLE_VOICE_MAGIC 0x43564F49u /* "CVOI" */
#define MAX_EXTRA_BYTES 128u
#define MAX_DECODE_BYTES (64u * 1024u * 1024u)

/* IXAudio2 2.9 vtable slots, verified on this host by
 * tests/xbox_standins_test.c (CreateSourceVoice is +0x28, DestroyVoice is
 * +0x90). */
#define IXAUDIO2_CREATE_SOURCE_VOICE_SLOT 5u
#define IXAUDIO2_VOICE_DESTROY_SLOT 18u

typedef gdkhost_hresult (GDKHOST_CALL* fn_create_source_voice)(
    void* engine, void** voice, const void* format, uint32_t flags,
    float max_frequency_ratio, void* callback, const void* sends,
    const void* effects);
typedef void (GDKHOST_CALL* fn_destroy_voice)(void* voice);

struct gdkhost_console_voice {
    uint32_t magic;
    void* source_voice;
    gdkhost_console_audio_info info;
    gdkhost_wave_format format;
    gdkhost_console_decoder decoder;
    uint8_t extra[MAX_EXTRA_BYTES];
};

static SRWLOCK g_decoder_lock = SRWLOCK_INIT;
static gdkhost_console_decoder g_decoder;

gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_set_console_decoder(
    const gdkhost_console_decoder* decoder)
{
    AcquireSRWLockExclusive(&g_decoder_lock);
    if (decoder) {
        g_decoder = *decoder;
    } else {
        memset(&g_decoder, 0, sizeof g_decoder);
    }
    ReleaseSRWLockExclusive(&g_decoder_lock);
    gdkhost_log(2, decoder ? "XAudio2 console decoder registered"
                           : "XAudio2 console decoder cleared");
    return GDKHOST_S_OK;
}

gdkhost_bool GDKHOST_CALL gdkhost_xaudio2_is_console_format(
    const gdkhost_wave_format* format)
{
    if (!format) return GDKHOST_FALSE;
    if (format->format_tag == GDKHOST_WAVE_FORMAT_XMA2) return GDKHOST_TRUE;
    if (format->format_tag == GDKHOST_WAVE_FORMAT_ADPCM) return GDKHOST_TRUE;
    return GDKHOST_FALSE;
}

static gdkhost_hresult console_probe(const gdkhost_wave_format* format,
                                     gdkhost_console_audio_info* info)
{
    gdkhost_console_decoder decoder;
    gdkhost_hresult hr;

    AcquireSRWLockShared(&g_decoder_lock);
    decoder = g_decoder;
    ReleaseSRWLockShared(&g_decoder_lock);
    if (!decoder.probe) {
        gdkhost_log(1, "XAudio2: console source format seen but no decoder is "
                       "registered; returning ERROR_NOT_SUPPORTED instead of "
                       "calling the PC engine");
        return GDKHOST_E_CONSOLE_FORMAT;
    }
    memset(info, 0, sizeof *info);
    hr = decoder.probe(format, info, decoder.user);
    if (hr < 0) return hr;
    if (info->channels == 0u || info->sample_rate == 0u ||
        info->bits_per_sample != 16u) {
        gdkhost_log(1, "XAudio2: console decoder returned an invalid PCM "
                       "format");
        return GDKHOST_E_INVALIDARG;
    }
    info->bytes_per_frame = (uint32_t)info->channels * 2u;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_probe_console_format(
    const gdkhost_wave_format* format, gdkhost_console_audio_info* info)
{
    if (!format || !info) return GDKHOST_E_POINTER;
    if (!gdkhost_xaudio2_is_console_format(format)) {
        return GDKHOST_E_INVALIDARG;
    }
    return console_probe(format, info);
}

static void fill_pcm_format(WAVEFORMATEX* pcm,
                            const gdkhost_console_audio_info* info)
{
    memset(pcm, 0, sizeof *pcm);
    pcm->wFormatTag = (WORD)GDKHOST_WAVE_FORMAT_PCM;
    pcm->nChannels = (WORD)info->channels;
    pcm->nSamplesPerSec = info->sample_rate;
    pcm->wBitsPerSample = 16;
    pcm->nBlockAlign = (WORD)info->bytes_per_frame;
    pcm->nAvgBytesPerSec = info->sample_rate * info->bytes_per_frame;
    pcm->cbSize = 0;
}

/* The host gdkhost_wave_format is layout-compatible with the WAVEFORMATEX
 * prefix, but its extension pointer is not at offset 18.  Build a real
 * WAVEFORMATEX followed immediately by the extension bytes before handing a
 * non-console format to the PC engine. */
typedef struct wave_buffer {
    WAVEFORMATEX header;
    uint8_t extra[MAX_EXTRA_BYTES];
} wave_buffer;

static gdkhost_hresult build_wave_format(const gdkhost_wave_format* format,
                                         wave_buffer* buffer,
                                         const WAVEFORMATEX** out)
{
    if (!format || !buffer || !out) return GDKHOST_E_POINTER;
    if (format->cb_size > MAX_EXTRA_BYTES) return GDKHOST_E_INVALIDARG;
    memset(buffer, 0, sizeof *buffer);
    buffer->header.wFormatTag = format->format_tag;
    buffer->header.nChannels = format->channels;
    buffer->header.nSamplesPerSec = format->samples_per_sec;
    buffer->header.nAvgBytesPerSec = format->avg_bytes_per_sec;
    buffer->header.nBlockAlign = format->block_align;
    buffer->header.wBitsPerSample = format->bits_per_sample;
    buffer->header.cbSize = format->cb_size;
    if (format->cb_size != 0u) {
        if (!format->extra) return GDKHOST_E_INVALIDARG;
        memcpy(buffer->extra, format->extra, format->cb_size);
    }
    *out = &buffer->header;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_create_source_voice(
    gdkhost_IXAudio2* engine, void** source_voice,
    const gdkhost_wave_format* format, uint32_t flags, float max_frequency_ratio,
    void* callback, const void* sends, const void* effects)
{
    void** vtbl;
    fn_create_source_voice create;
    wave_buffer buffer;
    const WAVEFORMATEX* wave = NULL;
    gdkhost_hresult hr;

    if (!source_voice) return GDKHOST_E_POINTER;
    *source_voice = NULL;
    if (!engine || !format) return GDKHOST_E_INVALIDARG;
    if (gdkhost_xaudio2_is_console_format(format)) {
        gdkhost_log(1, "XAudio2: refusing to pass a console source format to "
                       "the PC engine; use gdkhost_xaudio2_create_console_voice");
        return GDKHOST_E_CONSOLE_FORMAT;
    }
    hr = build_wave_format(format, &buffer, &wave);
    if (hr < 0) return hr;
    vtbl = *(void***)engine;
    if (!vtbl || !vtbl[IXAUDIO2_CREATE_SOURCE_VOICE_SLOT]) {
        return GDKHOST_E_INVALIDARG;
    }
    create = (fn_create_source_voice)vtbl[IXAUDIO2_CREATE_SOURCE_VOICE_SLOT];
    return create(engine, source_voice, wave, flags, max_frequency_ratio,
                  callback, sends, effects);
}

gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_create_console_voice(
    gdkhost_IXAudio2* engine, gdkhost_console_voice** out,
    const gdkhost_wave_format* format, uint32_t flags, float max_frequency_ratio,
    void* callback, const void* sends, const void* effects)
{
    gdkhost_console_audio_info info;
    gdkhost_console_voice* voice;
    WAVEFORMATEX pcm;
    void** vtbl;
    fn_create_source_voice create;
    gdkhost_hresult hr;

    if (!out) return GDKHOST_E_POINTER;
    *out = NULL;
    if (!engine || !format) return GDKHOST_E_INVALIDARG;
    if (!gdkhost_xaudio2_is_console_format(format)) {
        return GDKHOST_E_INVALIDARG;
    }
    hr = console_probe(format, &info);
    if (hr < 0) return hr;

    voice = (gdkhost_console_voice*)calloc(1, sizeof *voice);
    if (!voice) return GDKHOST_E_OUTOFMEMORY;
    voice->magic = CONSOLE_VOICE_MAGIC;
    voice->info = info;
    voice->format = *format;
    voice->format.extra = NULL;
    voice->format.extra_size = 0u;
    AcquireSRWLockShared(&g_decoder_lock);
    voice->decoder = g_decoder;
    ReleaseSRWLockShared(&g_decoder_lock);
    if (format->extra && format->cb_size != 0u) {
        uint32_t copy = format->cb_size;
        if (copy > MAX_EXTRA_BYTES) copy = MAX_EXTRA_BYTES;
        memcpy(voice->extra, format->extra, copy);
        voice->format.extra = voice->extra;
        voice->format.extra_size = copy;
    }

    fill_pcm_format(&pcm, &info);
    vtbl = *(void***)engine;
    if (!vtbl || !vtbl[IXAUDIO2_CREATE_SOURCE_VOICE_SLOT]) {
        free(voice);
        return GDKHOST_E_INVALIDARG;
    }
    create = (fn_create_source_voice)vtbl[IXAUDIO2_CREATE_SOURCE_VOICE_SLOT];
    hr = create(engine, &voice->source_voice, &pcm, flags, max_frequency_ratio,
                callback, sends, effects);
    if (hr < 0) {
        free(voice);
        return hr;
    }
    *out = voice;
    return GDKHOST_S_OK;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_console_voice_decode(
    gdkhost_console_voice* voice, const void* encoded, uint32_t encoded_size,
    void** pcm, uint32_t* pcm_size)
{
    gdkhost_console_decoder decoder;
    uint64_t capacity;
    void* buffer;
    uint32_t produced = 0;
    gdkhost_hresult hr;

    if (pcm) *pcm = NULL;
    if (pcm_size) *pcm_size = 0;
    if (!voice || voice->magic != CONSOLE_VOICE_MAGIC) {
        return GDKHOST_E_INVALIDARG;
    }
    if (!encoded || encoded_size == 0u || !pcm || !pcm_size) {
        return GDKHOST_E_POINTER;
    }
    decoder = voice->decoder;
    if (!decoder.decode) return GDKHOST_E_CONSOLE_FORMAT;

    capacity = (uint64_t)encoded_size * 32u + 4096u;
    if (capacity > MAX_DECODE_BYTES) capacity = MAX_DECODE_BYTES;
    buffer = malloc((size_t)capacity);
    if (!buffer) return GDKHOST_E_OUTOFMEMORY;
    hr = decoder.decode(&voice->format, encoded, encoded_size, buffer,
                        (uint32_t)capacity, &produced, decoder.user);
    if (hr < 0 || produced == 0u || produced > capacity) {
        free(buffer);
        return (hr < 0) ? hr : GDKHOST_E_FAIL;
    }
    *pcm = buffer;
    *pcm_size = produced;
    return GDKHOST_S_OK;
}

void* GDKHOST_CALL gdkhost_xaudio2_console_voice_source(
    gdkhost_console_voice* voice)
{
    if (!voice || voice->magic != CONSOLE_VOICE_MAGIC) return NULL;
    return voice->source_voice;
}

gdkhost_hresult GDKHOST_CALL gdkhost_xaudio2_console_voice_info(
    gdkhost_console_voice* voice, gdkhost_console_audio_info* info)
{
    if (!voice || voice->magic != CONSOLE_VOICE_MAGIC || !info) {
        return GDKHOST_E_INVALIDARG;
    }
    *info = voice->info;
    return GDKHOST_S_OK;
}

void GDKHOST_CALL gdkhost_xaudio2_console_voice_destroy(
    gdkhost_console_voice* voice)
{
    void** vtbl;
    fn_destroy_voice destroy;

    if (!voice || voice->magic != CONSOLE_VOICE_MAGIC) return;
    if (voice->source_voice) {
        vtbl = *(void***)voice->source_voice;
        if (vtbl && vtbl[IXAUDIO2_VOICE_DESTROY_SLOT]) {
            destroy = (fn_destroy_voice)vtbl[IXAUDIO2_VOICE_DESTROY_SLOT];
            destroy(voice->source_voice);
        }
    }
    voice->magic = 0u;
    free(voice);
}
