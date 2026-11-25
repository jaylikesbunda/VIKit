/* fx_premenu_imports -- every pre-menu import the Psychonauts 2 triage left
 * as a trap, bound by the loader.  Only one safe hosted call is made
 * (XApuGetResultCount(NULL, NULL), which returns 0); everything else is
 * referenced through a volatile sink so the PE keeps the IAT entry without
 * calling a service.
 *
 * The imports prove the binding classes:
 *
 *   host_native : MFPlat.DLL (11 MF*), MFReadWrite.dll (2
 *                 MFCreateSourceReader*), Windows.Media.MediaControl.DLL
 *                 (CreateRenderAudioStateMonitorForCategoryAndDeviceRole)
 *   hosted      : GameInput.dll!#1, xapu.dll (XApuConnect / Disconnect /
 *                 EnqueueCommand / DequeueResult / GetResultCount /
 *                 GetUtilization)
 *   boundary    : GameChat2.dll!GameChatFailFastWithInform (noreturn
 *                 fail-fast; chat is not hosted)
 *
 * EXPECTS: exit 0, furthest main_winmain, no first failure, zero traps and
 * zero abi_refused imports.
 */
#include <windows.h>
#include <stdio.h>

#include "gdkhost/xbox_standins.h"

/* Media Foundation platform (11 observed imports). */
__declspec(dllimport) long MFStartup(unsigned version, unsigned flags);
__declspec(dllimport) long MFPutWorkItem2(unsigned queue, int priority,
                                          void* callback, void* context);
__declspec(dllimport) long MFCreateAsyncResult(void* object, void* callback,
                                               void* context, void** result);
__declspec(dllimport) long long MFllMulDiv(long long a, long long b,
                                           long long c, long long d);
__declspec(dllimport) long MFCreateWaveFormatExFromMFMediaType(
    void* media_type, void** wave_format, unsigned* size, unsigned flags);
__declspec(dllimport) long MFCreateFile(unsigned access, unsigned open,
                                        unsigned attributes,
                                        const wchar_t* url, void** byte_stream);
__declspec(dllimport) long MFShutdown(void);
__declspec(dllimport) long MFCreateAttributes(void** attributes,
                                              unsigned initial_size);
__declspec(dllimport) long MFCreateSourceResolver(void** resolver);
__declspec(dllimport) long MFCreateMediaType(void** media_type);
__declspec(dllimport) long MFInvokeCallback(void* async_result);

/* Media Foundation source reader (2 observed imports). */
__declspec(dllimport) long MFCreateSourceReaderFromMediaSource(
    void* media_source, void* attributes, void** source_reader);
__declspec(dllimport) long MFCreateSourceReaderFromByteStream(
    void* byte_stream, void* attributes, void** source_reader);

/* Windows Media audio-state monitor. */
__declspec(dllimport) long CreateRenderAudioStateMonitorForCategoryAndDeviceRole(
    int category, int role, void** monitor);

/* GameInput by ordinal 1 (GameInputCreate). */
__declspec(dllimport) long GameInputCreate(void** game_input);

/* xapu.dll decoder queue. */
__declspec(dllimport) long XApuConnect(const gdkhost_xapu_connect_input* input,
                                       gdkhost_xapu_connect_output* output,
                                       void** handle);
__declspec(dllimport) long XApuDisconnect(void* handle);
__declspec(dllimport) long XApuEnqueueCommand(
    void* handle, const gdkhost_xapu_command* command, unsigned* count);
__declspec(dllimport) long XApuDequeueResult(void* handle,
                                             gdkhost_xapu_result* result);
__declspec(dllimport) unsigned XApuGetResultCount(void* handle,
                                                  unsigned* total);
__declspec(dllimport) long XApuGetUtilization(unsigned process,
                                              unsigned streams,
                                              unsigned* utilization);

/* GameChat2 policy boundary (noreturn; never called by this fixture). */
__declspec(dllimport) void GameChatFailFastWithInform(long hr,
                                                      const char* message);

/* A volatile sink keeps every import referenced.  A plain const table was
 * folded away by the optimiser and the linker dropped the IAT entries. */
static void* volatile g_import_sink;

static void touch_imports(void)
{
    g_import_sink = (void*)&MFStartup;
    g_import_sink = (void*)&MFPutWorkItem2;
    g_import_sink = (void*)&MFCreateAsyncResult;
    g_import_sink = (void*)&MFllMulDiv;
    g_import_sink = (void*)&MFCreateWaveFormatExFromMFMediaType;
    g_import_sink = (void*)&MFCreateFile;
    g_import_sink = (void*)&MFShutdown;
    g_import_sink = (void*)&MFCreateAttributes;
    g_import_sink = (void*)&MFCreateSourceResolver;
    g_import_sink = (void*)&MFCreateMediaType;
    g_import_sink = (void*)&MFInvokeCallback;
    g_import_sink = (void*)&MFCreateSourceReaderFromMediaSource;
    g_import_sink = (void*)&MFCreateSourceReaderFromByteStream;
    g_import_sink = (void*)&CreateRenderAudioStateMonitorForCategoryAndDeviceRole;
    g_import_sink = (void*)&GameInputCreate;
    g_import_sink = (void*)&XApuConnect;
    g_import_sink = (void*)&XApuDisconnect;
    g_import_sink = (void*)&XApuEnqueueCommand;
    g_import_sink = (void*)&XApuDequeueResult;
    g_import_sink = (void*)&XApuGetResultCount;
    g_import_sink = (void*)&XApuGetUtilization;
    g_import_sink = (void*)&GameChatFailFastWithInform;
}

int main(int argc, char** argv)
{
    unsigned count = 0xFFFFFFFFu;
    unsigned total = 0xFFFFFFFFu;

    (void)argv;
    touch_imports();

    /* One safe hosted call so the loader infers main_winmain from a
     * non-system import.  A NULL client has no queue and reports zero. */
    count = XApuGetResultCount(NULL, &total);

    printf("fx_premenu_imports: imports bound, xapu count=%u total=%u\n",
           count, total);
    if (count != 0u || total != 0u) return 1;
    return argc == 12345 ? 2 : 0;
}
