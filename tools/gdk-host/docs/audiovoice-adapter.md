# Plugging `tools/audio-voice` into the console voice seam

`gdk-host` does not link or call `tools/audio-voice`, and it never opens
`audio.rpf`.  The two trees meet through a small callback contract in
`include/gdkhost/xaudio2_9.h`:

```c
typedef struct gdkhost_console_decoder {
    gdkhost_console_probe_fn  probe;   /* format -> PCM output format */
    gdkhost_console_decode_fn decode;  /* encoded block -> s16 PCM */
    void*                     user;
} gdkhost_console_decoder;
```

A port that has an AWC stream (or any XMA2/ADPCM payload) registers an
adapter once:

```c
static gdkhost_hresult GDKHOST_CALL av_probe(
    const gdkhost_wave_format* format, gdkhost_console_audio_info* info,
    void* user)
{
    (void)user;
    /* audio-voice's av_format already carries rate/channels for the stream;
       copy the values the AWC parser produced for this voice. */
    info->codec = format->format_tag;
    info->sample_rate = 48000;   /* av_format.rate */
    info->channels = 1;          /* av_format.channels */
    info->bits_per_sample = 16;
    info->bytes_per_frame = 2;
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL av_decode(
    const gdkhost_wave_format* format, const void* encoded,
    uint32_t encoded_size, void* pcm, uint32_t pcm_capacity,
    uint32_t* pcm_size, void* user)
{
    av_awc* awc = (av_awc*)user;   /* opened by the port, read-only */
    int16_t* out = (int16_t*)pcm;
    av_decode_stats stats;
    av_result result;

    (void)format;
    /* av_decode_stream_alloc() owns the AWC packet iteration; for a single
       encoded block the port can instead call its packet sink.  The output
       is signed 16-bit LE interleaved PCM, exactly what XAudio2 wants. */
    result = av_decode_stream_alloc(awc, 0, NULL, &out, NULL, &stats,
                                    NULL, 0);
    if (result != AV_OK) return (gdkhost_hresult)result;
    if (stats.bytes_out > pcm_capacity) {
        free(out);
        return GDKHOST_E_OUTOFMEMORY;
    }
    memcpy(pcm, out, (size_t)stats.bytes_out);
    *pcm_size = (uint32_t)stats.bytes_out;
    free(out);
    return GDKHOST_S_OK;
}

static gdkhost_console_decoder g_decoder = { av_probe, av_decode, NULL };

gdkhost_xaudio2_set_console_decoder(&g_decoder);
```

Then a console `CreateSourceVoice` call becomes:

```c
gdkhost_console_voice* voice = NULL;
gdkhost_xaudio2_create_console_voice(engine, &voice, &xma2_format, 0,
                                     2.0f, callback, NULL, NULL);
/* decode each encoded block, then submit the PCM through the real source
   voice returned by gdkhost_xaudio2_console_voice_source(voice) */
```

The probe/decode contract is deliberately payload-agnostic: it matches
`av_decode_stream`/`av_decode_stream_alloc` output (s16 PCM), but it does not
require an AWC file for the synthetic test.  `tests/audio_voice_test.c` uses a
fake decoder to prove the XMA2 path creates a PCM voice and never reaches the
PC engine's XMA2 rejection (`XAUDIO2_E_INVALID_CALL`).

A raw call to the engine's own `CreateSourceVoice` slot cannot be intercepted
without a binary shim.  The port must route console formats through
`gdkhost_xaudio2_create_source_voice` / `gdkhost_xaudio2_create_console_voice`.
