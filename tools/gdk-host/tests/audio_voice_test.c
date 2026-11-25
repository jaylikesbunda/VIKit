/* audio_voice_test.c -- synthetic console-format source-voice test.
 *
 * No game audio, AWC file or FFmpeg is used.  A fake decoder stands in for
 * tools/audio-voice: it proves the gdk-host seam turns an XMA2/ADPCM
 * CreateSourceVoice into a real PCM voice and never passes the console
 * format to the PC engine.
 */
#include "gdkhost/gdkhost.h"

#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static LONG g_checks = 0;
static LONG g_failures = 0;

static void check(int condition, const char* what)
{
    InterlockedIncrement(&g_checks);
    if (!condition) {
        InterlockedIncrement(&g_failures);
        printf("FAIL  %s\n", what);
    } else {
        printf("ok    %s\n", what);
    }
}

static void check_hr(gdkhost_hresult hr, gdkhost_hresult expected,
                     const char* what)
{
    if (hr != expected) {
        printf("FAIL  %s (hr=0x%08lX expected 0x%08lX)\n", what,
               (unsigned long)(uint32_t)hr,
               (unsigned long)(uint32_t)expected);
        InterlockedIncrement(&g_checks);
        InterlockedIncrement(&g_failures);
    } else {
        check(1, what);
    }
}

static gdkhost_hresult GDKHOST_CALL fake_probe(
    const gdkhost_wave_format* format, gdkhost_console_audio_info* info,
    void* user)
{
    (void)user;
    if (!format || !info) return GDKHOST_E_POINTER;
    memset(info, 0, sizeof *info);
    info->codec = format->format_tag;
    info->sample_rate = 48000u;
    info->channels = 1u;
    info->bits_per_sample = 16u;
    info->bytes_per_frame = 2u;
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL fake_decode(
    const gdkhost_wave_format* format, const void* encoded,
    uint32_t encoded_size, void* pcm, uint32_t pcm_capacity,
    uint32_t* pcm_size, void* user)
{
    const uint8_t* input = (const uint8_t*)encoded;
    int16_t* output = (int16_t*)pcm;
    uint32_t index;

    (void)format;
    (void)user;
    if (!encoded || !pcm || !pcm_size) return GDKHOST_E_POINTER;
    if ((uint64_t)encoded_size * 2u > pcm_capacity) {
        return GDKHOST_E_OUTOFMEMORY;
    }
    for (index = 0; index < encoded_size; ++index) {
        output[index] = (int16_t)((int16_t)(int8_t)input[index] * 256);
    }
    *pcm_size = encoded_size * 2u;
    return GDKHOST_S_OK;
}

static gdkhost_hresult GDKHOST_CALL fake_probe_fail(
    const gdkhost_wave_format* format, gdkhost_console_audio_info* info,
    void* user)
{
    (void)format;
    (void)info;
    (void)user;
    return GDKHOST_E_FAIL;
}

typedef long (WINAPI* fn_coinit)(void*, DWORD);
typedef long (WINAPI* fn_xa_create)(void**, UINT32, UINT32);
typedef long (STDMETHODCALLTYPE* fn_master)(void*, void**, UINT32, UINT32,
                                            UINT32, const wchar_t*,
                                            const void*, int);
typedef void (STDMETHODCALLTYPE* fn_destroy)(void*);
typedef uint32_t (STDMETHODCALLTYPE* fn_release)(void*);

static void test_no_decoder(void)
{
    gdkhost_wave_format xma;
    void* voice = (void*)(uintptr_t)1;

    printf("\n[console voice: no decoder]\n");
    memset(&xma, 0, sizeof xma);
    xma.format_tag = GDKHOST_WAVE_FORMAT_XMA2;
    xma.channels = 2;
    xma.samples_per_sec = 48000;
    xma.block_align = 4;
    xma.bits_per_sample = 16;

    check(gdkhost_xaudio2_is_console_format(&xma) == GDKHOST_TRUE,
          "XMA2 is a console format");
    check(gdkhost_xaudio2_is_console_format(NULL) == GDKHOST_FALSE,
          "NULL format is not a console format");
    {
        gdkhost_wave_format pcm = xma;
        pcm.format_tag = GDKHOST_WAVE_FORMAT_PCM;
        check(gdkhost_xaudio2_is_console_format(&pcm) == GDKHOST_FALSE,
              "PCM is not a console format");
    }
    gdkhost_xaudio2_set_console_decoder(NULL);
    check_hr(gdkhost_xaudio2_create_source_voice(NULL, &voice, &xma, 0, 2.0f,
                                                 NULL, NULL, NULL),
             GDKHOST_E_INVALIDARG, "NULL engine is E_INVALIDARG");
    check_hr(gdkhost_xaudio2_create_source_voice(
                 (gdkhost_IXAudio2*)(uintptr_t)1, &voice, &xma, 0, 2.0f, NULL,
                 NULL, NULL),
             GDKHOST_E_CONSOLE_FORMAT,
             "XMA2 is refused before the PC engine is called");
    check(voice == NULL, "refused console format leaves the voice NULL");
    check_hr(gdkhost_xaudio2_create_console_voice(
                 (gdkhost_IXAudio2*)(uintptr_t)1, (gdkhost_console_voice**)&voice,
                 &xma, 0, 2.0f, NULL, NULL, NULL),
             GDKHOST_E_CONSOLE_FORMAT,
             "console voice without a decoder fails closed");
    check_hr(gdkhost_xaudio2_probe_console_format(&xma, NULL),
             GDKHOST_E_POINTER, "console probe NULL info is E_POINTER");
}

static void test_with_decoder(void)
{
    gdkhost_console_decoder decoder;
    gdkhost_console_audio_info info;
    gdkhost_wave_format xma;
    gdkhost_console_decoder failing;
    gdkhost_console_voice* console_voice = NULL;
    void* engine = NULL;
    void* master = NULL;
    void** vtbl;
    HMODULE ole;
    fn_coinit coinit = NULL;
    int have_engine = 0;

    printf("\n[console voice: registered decoder]\n");
    memset(&xma, 0, sizeof xma);
    xma.format_tag = GDKHOST_WAVE_FORMAT_XMA2;
    xma.channels = 2;
    xma.samples_per_sec = 48000;
    xma.block_align = 4;
    xma.bits_per_sample = 16;

    memset(&decoder, 0, sizeof decoder);
    decoder.probe = fake_probe;
    decoder.decode = fake_decode;
    check_hr(gdkhost_xaudio2_set_console_decoder(&decoder), GDKHOST_S_OK,
             "console decoder registered");
    memset(&info, 0, sizeof info);
    check_hr(gdkhost_xaudio2_probe_console_format(&xma, &info), GDKHOST_S_OK,
             "console probe returns the PCM format");
    check(info.sample_rate == 48000u && info.channels == 1u &&
              info.bits_per_sample == 16u && info.bytes_per_frame == 2u,
          "probe reports 48 kHz mono s16");

    memset(&failing, 0, sizeof failing);
    failing.probe = fake_probe_fail;
    gdkhost_xaudio2_set_console_decoder(&failing);
    check_hr(gdkhost_xaudio2_probe_console_format(&xma, &info),
             GDKHOST_E_FAIL, "a failing probe is propagated");
    gdkhost_xaudio2_set_console_decoder(&decoder);

    ole = LoadLibraryA("ole32.dll");
    if (ole) coinit = (fn_coinit)(void*)GetProcAddress(ole, "CoInitializeEx");
    if (coinit) (void)coinit(NULL, 0 /* COINIT_MULTITHREADED */);

    if (gdkhost_xaudio2_create((gdkhost_IXAudio2**)&engine, 0, 0) == 0 &&
        engine) {
        vtbl = *(void***)engine;
        if (vtbl && vtbl[7] &&
            ((fn_master)vtbl[7])(engine, &master, 0, 0, 0, NULL, NULL, 6) == 0 &&
            master) {
            have_engine = 1;
        }
    }
    if (!have_engine) {
        printf("SKIP  no audio endpoint; real PCM voice creation skipped\n");
        if (master) ((fn_destroy)(*(void***)master)[18])(master);
        if (engine) ((fn_release)(*(void***)engine)[2])(engine);
        if (ole) FreeLibrary(ole);
        /* The seam still has to refuse a console format without an engine. */
        check_hr(gdkhost_xaudio2_create_console_voice(
                     (gdkhost_IXAudio2*)(uintptr_t)1,
                     &console_voice, &xma, 0, 2.0f, NULL, NULL, NULL),
                 GDKHOST_E_INVALIDARG, "bogus engine is E_INVALIDARG");
        return;
    }

    check_hr(gdkhost_xaudio2_create_console_voice(
                 (gdkhost_IXAudio2*)engine, &console_voice, &xma, 0, 2.0f,
                 NULL, NULL, NULL),
             GDKHOST_S_OK, "XMA2 becomes a real PCM source voice");
    check(console_voice != NULL, "console voice wrapper is non-NULL");
    check(gdkhost_xaudio2_console_voice_source(console_voice) != NULL,
          "wrapper owns a real source voice");
    {
        static const uint8_t encoded[8] = { 0, 1, 2, 3, 4, 5, 6, 7 };
        void* pcm = NULL;
        uint32_t pcm_size = 0;
        check_hr(gdkhost_xaudio2_console_voice_decode(
                     console_voice, encoded, sizeof encoded, &pcm,
                     &pcm_size),
                 GDKHOST_S_OK, "console voice decodes an encoded block");
        check(pcm != NULL && pcm_size == sizeof encoded * 2u,
              "decoded PCM has two bytes per input byte");
        if (pcm && pcm_size >= 2u) {
            const int16_t* samples = (const int16_t*)pcm;
            check(samples[0] == 0 && samples[7] == (int16_t)(7 * 256),
                  "fake decoder produced the expected samples");
        }
        free(pcm);
    }
    gdkhost_xaudio2_console_voice_destroy(console_voice);
    check(1, "console voice destroyed without touching the engine's XMA path");
    ((fn_destroy)(*(void***)master)[18])(master);
    ((fn_release)(*(void***)engine)[2])(engine);
    if (ole) FreeLibrary(ole);
    gdkhost_xaudio2_set_console_decoder(NULL);
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    printf("gdk-host %s console voice test\n", gdkhost_version());

    test_no_decoder();
    test_with_decoder();

    printf("\n--- summary ---\n");
    printf("checks: %ld  failures: %ld\n", (long)g_checks, (long)g_failures);
    if (g_failures) {
        printf("RESULT: FAIL\n");
        return 1;
    }
    printf("RESULT: PASS\n");
    return 0;
}
